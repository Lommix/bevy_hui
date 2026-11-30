use crate::adaptor::AssetLoadAdaptor;
use crate::animation::{AnimationDirection, Atlas};
use crate::data::{Action, AttrTokens, Attribute, FontReference, HtmlTemplate, StyleAttr, XNode};
use crate::prelude::NodeType;
use crate::util::SlotMap;
use bevy::math::{Rect, UVec2, Vec2};
use bevy::platform::collections::HashMap;
use bevy::prelude::EaseFunction;
use bevy::sprite::{BorderRect, SliceScaleMode, TextureSlicer};
use bevy::text::{
    FontSize, FontStyle, FontWeight, Justify, LetterSpacing, LineBreak, LineHeight, TextLayout,
};
use bevy::ui::widget::{NodeImageMode, TextShadow};
use bevy::ui::{
    AlignContent, AlignItems, AlignSelf, BorderRadius, CornerRadius, Display, FlexDirection,
    FlexWrap, GlobalZIndex, GridAutoFlow, GridPlacement, GridTrack, JustifyContent, JustifyItems,
    JustifySelf, MaxTrackSizingFunction, MinTrackSizingFunction, Outline, Overflow, OverflowAxis,
    OverflowClipMargin, PositionType, RepeatedGridTrack, VisualBox, ZIndex,
};
use bevy::{
    color::Color,
    ui::{UiRect, Val},
};
use nom::sequence::pair;
use nom::{
    branch::alt,
    bytes::complete::{is_not, tag, take_until, take_while, take_while1, take_while_m_n},
    character::complete::{char, digit1, multispace0},
    combinator::{complete, eof, map, map_parser, not, opt, recognize, rest},
    error::{context, ContextError, ErrorKind, ParseError},
    multi::{many0, separated_list1},
    number::complete::float,
    sequence::{delimited, preceded, terminated, tuple},
    IResult, Parser,
};

impl std::fmt::Debug for XmlAttr<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "(prefix:{} key:{} value:{})",
            std::str::from_utf8(self.prefix.unwrap_or_default()).unwrap_or_default(),
            std::str::from_utf8(self.key).unwrap_or_default(),
            std::str::from_utf8(self.value).unwrap_or_default(),
        )
    }
}

pub fn parse_template<'a, 'b, E>(
    input: &'a [u8],
    loader: &'b mut impl AssetLoadAdaptor,
) -> IResult<&'a [u8], HtmlTemplate, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (_, mut xml) = parse_xml_node(input)?;

    let mut name = None;
    let mut properties = HashMap::default();
    let mut root = vec![];
    let mut content = SlotMap::<String>::default();

    for child in xml.children.drain(..) {
        match child.name {
            b"property" => {
                if let (Some(key), Some(value)) = (
                    child
                        .attributes
                        .iter()
                        .find_map(|attr| (attr.key == b"name").then_some(attr.value)),
                    child.value,
                ) {
                    let str_key = String::from_utf8_lossy(key).to_string();
                    let str_val = String::from_utf8_lossy(value).to_string();
                    properties.insert(str_key, str_val);
                };
            }
            b"name" => {
                if let Some(content) = child.value {
                    let str_name = String::from_utf8_lossy(content).to_string();
                    name = Some(str_name);
                };
            }
            _ => {
                let (_, node) = from_raw_xml::<E>(child, &mut content, loader)?;
                root.push(node);
            }
        }
    }

    Ok((
        "".as_bytes(),
        HtmlTemplate {
            name,
            properties,
            root,
            content,
        },
    ))
}

fn comments_trimmed<'a, E>(input: &'a [u8]) -> &'a [u8]
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    match parse_comment::<E>(input) {
        Ok((rest, _)) => rest,
        Err(_) => input,
    }
}

fn parse_comment<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], &'a [u8], E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    preceded(
        multispace0,
        delimited(tag("<!--"), take_until("-->"), tag("-->")),
    )(input)
}

// try from
fn from_raw_xml<'a, 'b, 'c, E>(
    mut xml: Xml<'a>,
    content_map: &'b mut SlotMap<String>,
    loader: &'c mut impl AssetLoadAdaptor,
) -> IResult<&'a [u8], XNode, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let mut xnode = XNode::default();
    let (_, node_type) = parse_node_type(xml.name)?;
    xnode.node_type = node_type;

    xnode.content_id = xml
        .value
        .map(|bytes| String::from_utf8_lossy(bytes).to_string())
        .map(|raw| content_map.insert(raw))
        .unwrap_or_default();

    for attr in xml.attributes.iter() {
        let (_input, compiled_attr) = match xnode.node_type {
            NodeType::Custom(_) => {
                match attribute_from_parts::<E>(attr.prefix, attr.key, attr.value, loader) {
                    Ok(attr) => attr,
                    Err(_) => as_prop(attr.key, attr.value)?,
                }
            }
            _ => attribute_from_parts(attr.prefix, attr.key, attr.value, loader)?,
        };

        match compiled_attr {
            Attribute::Style(style_attr) => xnode.styles.push(style_attr),
            Attribute::PropertyDefinition(key, val) => {
                xnode.defs.insert(key, val);
            }
            Attribute::Name(s) => xnode.name = Some(s),
            Attribute::Uncompiled(attr_tokens) => xnode.uncompiled.push(attr_tokens),
            Attribute::Action(action) => xnode.event_listener.push(action),
            Attribute::Path(path) => xnode.src = Some(path),
            Attribute::Target(tar) => xnode.target = Some(tar),
            Attribute::Id(i) => xnode.id = Some(i),
            Attribute::Tag(key, val) => {
                xnode.tags.insert(key, val);
            }
            Attribute::Watch(watch_id) => xnode.watch = Some(watch_id),
        }
    }

    for child in xml.children.drain(..) {
        let (_, node) = from_raw_xml(child, content_map, loader)?;
        xnode.children.push(node);
    }

    Ok(("".as_bytes(), xnode))
}

struct Xml<'a> {
    prefix: Option<&'a [u8]>,
    name: &'a [u8],
    value: Option<&'a [u8]>,
    attributes: Vec<XmlAttr<'a>>,
    children: Vec<Xml<'a>>,
}

struct XmlAttr<'a> {
    prefix: Option<&'a [u8]>,
    key: &'a [u8],
    value: &'a [u8],
}

impl std::fmt::Debug for Xml<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "\n prefix:{} \n name:{} \n value:{} \n attributes:{:?} \n children:{:?}",
            std::str::from_utf8(self.prefix.unwrap_or_default()).unwrap_or_default(),
            std::str::from_utf8(self.name).unwrap_or_default(),
            std::str::from_utf8(self.value.unwrap_or_default()).unwrap_or_default(),
            self.attributes,
            self.children,
        )
    }
}

fn parse_xml_node<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Xml<'a>, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let input = comments_trimmed::<E>(input);
    let (input, _) = multispace0(input)?;
    not(tag("</"))(input)?;

    let (input, (prefix, start_name)) = preceded(
        tag("<"),
        preceded(multispace0, tuple((parse_prefix0, take_snake))),
    )(input)?;
    let (input, attributes) = parse_xml_attr(input)?;
    let (input, is_empty) = alt((
        preceded(multispace0, tag("/>")).map(|_| true),
        preceded(multispace0, tag(">")).map(|_| false),
    ))(input)?;

    if is_empty {
        return Ok((
            input,
            Xml {
                prefix,
                name: start_name,
                attributes,
                value: None,
                children: vec![],
            },
        ));
    }

    // Parse content: interleave text and child nodes until we hit the closing tag
    let mut input = comments_trimmed::<E>(input);
    let mut children = vec![];
    let mut text_parts: Vec<&[u8]> = vec![];

    loop {
        // Try to parse text content before next child or closing tag
        let (rest, text) = take_while(|b: u8| b != b'<')(input)?;
        if text.len() > 0 {
            text_parts.push(text);
        }
        input = rest;

        // Trim any comments
        input = comments_trimmed::<E>(input);

        // Check if we've reached the closing tag
        if let Ok(_) = tag::<_, _, E>("</")(input) {
            break;
        }

        // Try to parse a child node
        match parse_xml_node::<E>(input) {
            Ok((rest, child)) => {
                children.push(child);
                input = comments_trimmed::<E>(rest);
            }
            Err(_) => {
                // No more children, should be at closing tag
                break;
            }
        }
    }

    // Combine all text parts into a single value
    // For typical cases there's only one text part; for mixed content, use the first
    let value = text_parts.into_iter().find(|t| t.len() > 0);

    let (input, (end_prefix, end_name)) = parse_xml_end(input)?;
    if start_name != end_name || prefix != end_prefix {
        let err = E::from_error_kind(input, ErrorKind::Tag);
        return Err(nom::Err::Failure(E::add_context(
            input,
            "unclosed tag",
            err,
        )));
    }
    Ok((
        input,
        Xml {
            prefix,
            name: start_name,
            attributes,
            value,
            children,
        },
    ))
}

fn parse_xml_end<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], (Option<&'a [u8]>, &'a [u8]), E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, (_, prefix, end_tag, _, _)) =
        tuple((tag("</"), parse_prefix0, take_snake, multispace0, tag(">")))(input)?;

    Ok((input, (prefix, end_tag)))
}

fn parse_xml_attr<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Vec<XmlAttr<'a>>, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    many0(map(
        tuple((
            preceded(multispace0, parse_prefix0),
            terminated(
                take_identifier_starting_with_letter,
                delimited(multispace0, tag("="), multispace0),
            ),
            delimited(tag("\""), is_not("\""), tag("\"")),
        )),
        |(prefix, key, value)| XmlAttr { prefix, key, value },
    ))(input)
}

fn parse_node_type<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], NodeType, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    alt((
        map(tag("node"), |_| NodeType::Node),
        map(tag("image"), |_| NodeType::Image),
        map(tag("button"), |_| NodeType::Button),
        map(tag("text"), |_| NodeType::Text),
        map(tag("slot"), |_| NodeType::Slot),
        map(tag("template"), |_| NodeType::Template),
        map(rest, |val| {
            let custom = String::from_utf8_lossy(val).to_string();
            NodeType::Custom(custom)
        }),
    ))(input)
}

fn parse_uncompiled<'a>(
    prefix: Option<&'a [u8]>,
    key: &'a [u8],
    value: &'a [u8],
) -> Option<Attribute> {
    let value_str = std::str::from_utf8(value).ok()?;
    let (literal_prefix, var_name, _) = crate::compile::find_template_var(value_str)?;
    // Attribute values must start directly with `{var}` – no leading literal text.
    if !literal_prefix.is_empty() {
        return None;
    }
    Some(Attribute::Uncompiled(AttrTokens {
        prefix: prefix.map(|p| String::from_utf8_lossy(p).to_string()),
        ident: String::from_utf8_lossy(key).to_string(),
        key: var_name.to_string(),
    }))
}

pub(crate) fn as_prop<'a, E>(key: &'a [u8], value: &'a [u8]) -> IResult<&'a [u8], Attribute, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (_, key_str) = as_string(key)?;
    let (_, value_str) = as_string(value)?;
    Ok((key, Attribute::PropertyDefinition(key_str, value_str)))
}

pub(crate) fn attribute_from_parts<'a, 'b, 'c, E>(
    prefix: Option<&'a [u8]>,
    key: &'a [u8],
    value: &'a [u8],
    loader: &'c mut impl AssetLoadAdaptor,
) -> IResult<&'a [u8], Attribute, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    if let Some(attr) = parse_uncompiled(prefix, key, value) {
        return Ok((b"", attr));
    }

    if let Some(b"tag") = prefix {
        let (_, prop_ident) = as_string(key)?;
        let (_, prop_value) = as_string(value)?;
        return Ok((b"", Attribute::Tag(prop_ident, prop_value)));
    }

    match key {
        b"watch" => {
            let (_, val) = as_string(value)?;
            Ok((key, Attribute::Watch(val)))
        }
        b"id" => {
            let (_, val) = as_string(value)?;
            Ok((key, Attribute::Id(val)))
        }
        b"target" => {
            let (_, val) = as_string(value)?;
            Ok((key, Attribute::Target(val)))
        }
        b"src" => {
            let (_, val) = as_string(value)?;
            Ok((key, Attribute::Path(val)))
        }
        b"on_enter" => {
            let (_, list) = as_string_list(value)?;
            Ok((key, Attribute::Action(Action::OnEnter(list))))
        }
        b"on_exit" => {
            let (_, list) = as_string_list(value)?;
            Ok((key, Attribute::Action(Action::OnExit(list))))
        }
        b"on_press" => {
            let (_, list) = as_string_list(value)?;
            Ok((key, Attribute::Action(Action::OnPress(list))))
        }
        b"on_spawn" => {
            let (_, list) = as_string_list(value)?;
            Ok((key, Attribute::Action(Action::OnSpawn(list))))
        }
        b"on_change" => {
            let (_, list) = as_string_list(value)?;
            Ok((key, Attribute::Action(Action::OnChange(list))))
        }
        _ => {
            let (_, style) = parse_style(prefix, key, value, loader)?;
            Ok((key, Attribute::Style(style)))
        }
    }
}

#[rustfmt::skip]
fn parse_style<'a, E>(
    prefix: Option<&'a [u8]>,
    ident: &'a [u8],
    value: &'a [u8],
    loader: &mut impl AssetLoadAdaptor
) -> IResult<&'a [u8], StyleAttr,E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, style) = match ident {
        b"bottom" => map(parse_val, StyleAttr::Bottom)(value)?,
        b"top" => map(parse_val, StyleAttr::Top)(value)?,
        b"right" => map(parse_val, StyleAttr::Right)(value)?,
        b"left" => map(parse_val, StyleAttr::Left)(value)?,
        b"height" => map(parse_val, StyleAttr::Height)(value)?,
        b"width" => map(parse_val, StyleAttr::Width)(value)?,
        b"padding" => map(parse_ui_rect, StyleAttr::Padding)(value)?,
        b"margin" => map(parse_ui_rect, StyleAttr::Margin)(value)?,
        b"border" => map(parse_ui_rect, StyleAttr::Border)(value)?,
        b"border_radius" => map(parse_border_radius, StyleAttr::BorderRadius)(value)?,
        b"outline" => map(parse_outline, StyleAttr::Outline)(value)?,
        b"background" => map(parse_color, StyleAttr::Background)(value)?,
        b"border_color" => map(parse_color, StyleAttr::BorderColor)(value)?,
        b"font" => map(as_string, |str| StyleAttr::Font(FontReference::Handle((*loader).load(str))))(value)?,
        b"font_color" => map(parse_color, StyleAttr::FontColor)(value)?,
        b"text_layout" =>  map(parse_text_layout, StyleAttr::TextLayout)(value)?,
        b"font_size" => map(parse_font_size, StyleAttr::FontSize)(value)?,
        b"line_height" => map(parse_line_height, StyleAttr::LineHeight)(value)?,
        b"letter_spacing" => map(parse_letter_spacing, StyleAttr::LetterSpacing)(value)?,
        b"font_weight" => map(parse_font_weight, StyleAttr::FontWeight)(value)?,
        b"font_style" => map(parse_font_style, StyleAttr::FontStyle)(value)?,
        b"max_height" => map(parse_val, StyleAttr::MaxHeight)(value)?,
        b"max_width" => map(parse_val, StyleAttr::MaxWidth)(value)?,
        b"min_height" => map(parse_val, StyleAttr::MinHeight)(value)?,
        b"min_width" => map(parse_val, StyleAttr::MinWidth)(value)?,
        b"delay" => map(parse_delay, StyleAttr::Delay)(value)?,
        b"ease" => map(parse_easing, StyleAttr::Easing)(value)?,
        b"image_color" => map(parse_color, StyleAttr::ImageColor)(value)?,
        b"image_region" => map(parse_rect, StyleAttr::ImageRegion)(value)?,
        b"position" => map(parse_position_type, StyleAttr::Position)(value)?,
        b"display" => map(parse_display, StyleAttr::Display)(value)?,
        b"zindex" => map(parse_number, |i| StyleAttr::Zindex(ZIndex(i32::try_from(i).unwrap_or_default())))(value)?,
        b"global_zindex" => map(parse_number, |i| StyleAttr::GlobalZIndex(GlobalZIndex(i32::try_from(i).unwrap_or_default())))(value)?,
        b"aspect_ratio" => map(parse_float, StyleAttr::AspectRatio)(value)?,
        b"overflow" => map(parse_overflow, StyleAttr::Overflow)(value)?,
        b"overflow_clip_margin" => map(parse_overflow_margin, StyleAttr::OverflowClipMargin)(value)?,

        // align & justify
        b"align_self" => map(parse_align_self, StyleAttr::AlignSelf)(value)?,
        b"align_items" => map(parse_align_items, StyleAttr::AlignItems)(value)?,
        b"align_content" => map(parse_align_content, StyleAttr::AlignContent)(value)?,
        b"justify_self" => map(parse_justify_self, StyleAttr::JustifySelf)(value)?,
        b"justify_items" => map(parse_justify_items, StyleAttr::JustifyItems)(value)?,
        b"justify_content" => map(parse_justify_content, StyleAttr::JustifyContent)(value)?,

        // flex
        b"flex_direction" => map(parse_flex_direction, StyleAttr::FlexDirection)(value)?,
        b"flex_wrap" => map(parse_flex_wrap, StyleAttr::FlexWrap)(value)?,
        b"flex_grow" => map(float, StyleAttr::FlexGrow)(value)?,
        b"flex_shrink" => map(float, StyleAttr::FlexShrink)(value)?,
        b"flex_basis" => map(parse_val, StyleAttr::FlexBasis)(value)?,
        b"row_gap" => map(parse_val, StyleAttr::RowGap)(value)?,
        b"column_gap" => map(parse_val, StyleAttr::ColumnGap)(value)?,

        // grid
        b"grid_auto_flow" => map(parse_auto_flow, |v| StyleAttr::GridAutoFlow(v))(value)?,
        b"grid_auto_rows" => map(many0(parse_grid_track), |v| StyleAttr::GridAutoRows(v))(value)?,
        b"grid_auto_columns" => map(many0(parse_grid_track), |v| StyleAttr::GridAutoColumns(v))(value)?,
        b"grid_template_rows" => map(many0(parse_grid_track_repeated), |v| StyleAttr::GridTemplateRows(v))(value)?,
        b"grid_template_columns" => map(many0(parse_grid_track_repeated), |v| StyleAttr::GridTemplateColumns(v))(value)?,
        b"grid_row" => map(parse_grid_placement, |v| StyleAttr::GridRow(v))(value)?,
        b"grid_column" => map(parse_grid_placement, |v| StyleAttr::GridColumn(v))(value)?,

        //slices
        b"image_mode" => map(parse_image_scale_mode, |v| StyleAttr::ImageScaleMode(v))(value)?,

        //shadow
        b"shadow_color" => map(parse_color, StyleAttr::ShadowColor)(value)?,
        b"shadow_offset" => map(tuple((parse_val,preceded(multispace0,parse_val))),|(x,y)| StyleAttr::ShadowOffset(x,y))(value)?,
        b"shadow_blur" => map(parse_val, StyleAttr::ShadowBlur)(value)?,
        b"shadow_spread" => map(parse_val, StyleAttr::ShadowSpread)(value)?,
        b"text_shadow" => map(parse_text_shadow, StyleAttr::TextShadow)(value)?,

        //animation
        b"atlas" => map(parse_atlas, StyleAttr::Atlas)(value)?,
        b"duration" => map(parse_delay, StyleAttr::Duration)(value)?,
        b"direction" => map(parse_direction, StyleAttr::Direction)(value)?,
        b"iterations" => map(parse_number, StyleAttr::Iterations)(value)?,
        b"fps" => map(parse_number, StyleAttr::FPS)(value)?,
        b"frames" => map(parse_number_vec, StyleAttr::Frames)(value)?,

        #[cfg(feature = "picking")]
        b"pickable" => map(parse_pickable, |v| StyleAttr::Pickable(v))(value)?,

        _ => {
            let err = E::from_error_kind(
                ident,
                ErrorKind::NoneOf,
            );
            return Err(nom::Err::Error(E::add_context(ident, "Not a valid style", err)));
        }
    };

    match prefix {
        Some(b"pressed") => Ok((input, StyleAttr::Pressed(Box::new(style)))),
        Some(b"hover") => Ok((input, StyleAttr::Hover(Box::new(style)))),
        Some(b"active") => Ok((input, StyleAttr::Active(Box::new(style)))),
        _ => Ok((input, style)),
    }
}

fn parse_float<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], f32, E>
where
    E: nom::error::ParseError<&'a [u8]>,
{
    nom::number::complete::float(input)
}

/// like [parse_float] but never consumes an `e` exponent,
/// so unit suffixes starting with `e` (`em`) stay parseable
fn parse_unit_float<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], f32, E>
where
    E: nom::error::ParseError<&'a [u8]>,
{
    let (rest, bytes) = recognize(preceded(
        opt(alt((char('+'), char('-')))),
        alt((
            map(tuple((digit1, opt(preceded(char('.'), digit1)))), |_| ()),
            map(tuple((opt(digit1), char('.'), digit1)), |_| ()),
        )),
    ))(input)?;

    match std::str::from_utf8(bytes)
        .ok()
        .and_then(|s| s.parse::<f32>().ok())
    {
        Some(val) => Ok((rest, val)),
        None => Err(nom::Err::Error(E::from_error_kind(input, ErrorKind::Float))),
    }
}

fn parse_easing<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], EaseFunction, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    match input {
        b"quadratic_in" => Ok((input, EaseFunction::QuadraticIn)),
        b"quadratic_out" => Ok((input, EaseFunction::QuadraticOut)),
        b"quadratic_in_out" => Ok((input, EaseFunction::QuadraticInOut)),
        b"cubic_in" => Ok((input, EaseFunction::CubicIn)),
        b"cubic_out" => Ok((input, EaseFunction::CubicOut)),
        b"cubic_in_out" => Ok((input, EaseFunction::CubicInOut)),
        b"quartic_in" => Ok((input, EaseFunction::QuarticIn)),
        b"quartic_out" => Ok((input, EaseFunction::QuarticOut)),
        b"quartic_in_out" => Ok((input, EaseFunction::QuarticInOut)),
        b"quintic_in" => Ok((input, EaseFunction::QuinticIn)),
        b"quintic_out" => Ok((input, EaseFunction::QuinticOut)),
        b"quintic_in_out" => Ok((input, EaseFunction::QuinticInOut)),
        b"sine_in" => Ok((input, EaseFunction::SineIn)),
        b"sine_out" => Ok((input, EaseFunction::SineOut)),
        b"sine_in_out" => Ok((input, EaseFunction::SineInOut)),
        b"circular_in" => Ok((input, EaseFunction::CircularIn)),
        b"circular_out" => Ok((input, EaseFunction::CircularOut)),
        b"circular_in_out" => Ok((input, EaseFunction::CircularInOut)),
        b"exponential_in" => Ok((input, EaseFunction::ExponentialIn)),
        b"exponential_out" => Ok((input, EaseFunction::ExponentialOut)),
        b"exponential_in_out" => Ok((input, EaseFunction::ExponentialInOut)),
        b"elastic_in" => Ok((input, EaseFunction::ElasticIn)),
        b"elastic_out" => Ok((input, EaseFunction::ElasticOut)),
        b"elastic_in_out" => Ok((input, EaseFunction::ElasticInOut)),
        b"back_in" => Ok((input, EaseFunction::BackIn)),
        b"back_out" => Ok((input, EaseFunction::BackOut)),
        b"back_in_out" => Ok((input, EaseFunction::BackInOut)),
        b"bounce_in" => Ok((input, EaseFunction::BounceIn)),
        b"bounce_out" => Ok((input, EaseFunction::BounceOut)),
        b"bounce_in_out" => Ok((input, EaseFunction::BounceInOut)),
        _ => {
            let err = E::from_error_kind(input, ErrorKind::NoneOf);
            Err(nom::Err::Failure(E::add_context(
                input,
                "Is not a valid easing function",
                err,
            )))
        }
    }
}

fn parse_position_type<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], PositionType, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid `PositionType`, try `absolute` `relative`",
        alt((
            map(tag("absolute"), |_| PositionType::Absolute),
            map(tag("relative"), |_| PositionType::Relative),
        )),
    )(input)
}

fn parse_display<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Display, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid `Display`, try `none` `flex` `block` `grid`",
        alt((
            map(tag("none"), |_| Display::None),
            map(tag("flex"), |_| Display::Flex),
            map(tag("block"), |_| Display::Block),
            map(tag("grid"), |_| Display::Grid),
        )),
    )(input)
}

fn parse_overflow_margin<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], OverflowClipMargin, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid `OverflowClipMargin`, try `content_box (float)` `padding_box (float)` `border_box (float)`",
        map(
            tuple((
                parse_overflow_visual_box,
                preceded(multispace0, parse_float),
            )),
            |(visual_box, margin)| OverflowClipMargin { visual_box, margin },
        ),
    )(input)
}

fn parse_overflow_visual_box<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], VisualBox, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid `VisualBox`, try `content_box` `padding_box` `border_box`",
        alt((
            map(tag("content_box"), |_| VisualBox::ContentBox),
            map(tag("padding_box"), |_| VisualBox::PaddingBox),
            map(tag("border_box"), |_| VisualBox::BorderBox),
        )),
    )(input)
}

fn parse_overflow<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Overflow, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, (x, _, y)) = context(
        "Is not a valid `Overflow`, try `X-Value Y-Value`, use `visible` `hidden` `clip`",
        tuple((parse_overflow_axis, multispace0, parse_overflow_axis)),
    )(input)?;

    Ok((input, Overflow { x, y }))
}

fn parse_text_shadow<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], TextShadow, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    map(
        tuple((parse_vec2, preceded(multispace0, parse_color))),
        |(o, c)| TextShadow {
            offset: o,
            color: c,
        },
    )(input)
}

fn parse_overflow_axis<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], OverflowAxis, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    alt((
        map(tag("visible"), |_| OverflowAxis::Visible),
        map(tag("hidden"), |_| OverflowAxis::Hidden),
        map(tag("clip"), |_| OverflowAxis::Clip),
        map(tag("scroll"), |_| OverflowAxis::Scroll),
    ))(input)
}

fn parse_align_items<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], AlignItems, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid `AlignItems`, try `default` `center` `start` `flex_end` `stretch` `end` `baseline` `flex_start`",
        alt((
            map(tag("default"), |_| AlignItems::Default),
            map(tag("center"), |_| AlignItems::Center),
            map(tag("start"), |_| AlignItems::Start),
            map(tag("flex_end"), |_| AlignItems::FlexEnd),
            map(tag("stretch"), |_| AlignItems::Stretch),
            map(tag("end"), |_| AlignItems::End),
            map(tag("baseline"), |_| AlignItems::Baseline),
            map(tag("flex_start"), |_| AlignItems::FlexStart),
        )),
    )(input)
}

fn parse_align_content<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], AlignContent, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid `AlignContent`, try `space_evenly` `space_around` `space_between` `center` `start` `flex_end` `stretch` `end` `flex_start`",
    alt((
        map(tag("center"), |_| AlignContent::Center),
        map(tag("start"), |_| AlignContent::Start),
        map(tag("flex_end"), |_| AlignContent::FlexEnd),
        map(tag("stretch"), |_| AlignContent::Stretch),
        map(tag("end"), |_| AlignContent::End),
        map(tag("space_evenly"), |_| AlignContent::SpaceEvenly),
        map(tag("space_around"), |_| AlignContent::SpaceAround),
        map(tag("space_between"), |_| AlignContent::SpaceBetween),
        map(tag("flex_start"), |_| AlignContent::FlexStart),
    )))(input)
}

fn parse_align_self<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], AlignSelf, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid `AlignSelf`, try `auto` `start` `flex_end` `stretch` `end` `flex_start`",
        alt((
            map(tag("auto"), |_| AlignSelf::Auto),
            map(tag("center"), |_| AlignSelf::Center),
            map(tag("start"), |_| AlignSelf::Start),
            map(tag("flex_end"), |_| AlignSelf::FlexEnd),
            map(tag("stretch"), |_| AlignSelf::Stretch),
            map(tag("end"), |_| AlignSelf::End),
            map(tag("flex_start"), |_| AlignSelf::FlexStart),
        )),
    )(input)
}

fn parse_justify_items<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], JustifyItems, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid `JustifyItems`, try `default` `center` `start` `end` `baseline`",
        alt((
            map(tag("default"), |_| JustifyItems::Default),
            map(tag("center"), |_| JustifyItems::Center),
            map(tag("start"), |_| JustifyItems::Start),
            map(tag("stretch"), |_| JustifyItems::Stretch),
            map(tag("end"), |_| JustifyItems::End),
            map(tag("baseline"), |_| JustifyItems::Baseline),
        )),
    )(input)
}

fn parse_justify_content<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], JustifyContent, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "justifiy_content has no valid value. Try `center` `start` `flex_start` `stretch` `end` `space_evenly` `space_around` `space_between` `flex_start`",
        alt((
            map(tag("center"), |_| JustifyContent::Center),
            map(tag("start"), |_| JustifyContent::Start),
            map(tag("flex_end"), |_| JustifyContent::FlexEnd),
            map(tag("stretch"), |_| JustifyContent::Stretch),
            map(tag("end"), |_| JustifyContent::End),
            map(tag("space_evenly"), |_| JustifyContent::SpaceEvenly),
            map(tag("space_around"), |_| JustifyContent::SpaceAround),
            map(tag("space_between"), |_| JustifyContent::SpaceBetween),
            map(tag("flex_start"), |_| JustifyContent::FlexStart),
        )),
    )(input)
}

fn parse_justify_self<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], JustifySelf, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "justifiy_self has no valid value. Try `auto` `center` `start` `stretch` `end` `baseline`",
        alt((
            map(tag("auto"), |_| JustifySelf::Auto),
            map(tag("center"), |_| JustifySelf::Center),
            map(tag("start"), |_| JustifySelf::Start),
            map(tag("stretch"), |_| JustifySelf::Stretch),
            map(tag("end"), |_| JustifySelf::End),
            map(tag("baseline"), |_| JustifySelf::Baseline),
        )),
    )(input)
}

fn parse_flex_direction<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], FlexDirection, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "flex_direction has no valid value. Try `row` `column` `column_reverse` `row_reverse` `default`",
        alt((
            map(tag("row"), |_| FlexDirection::Row),
            map(tag("column"), |_| FlexDirection::Column),
            map(tag("column_reverse"), |_| FlexDirection::ColumnReverse),
            map(tag("row_reverse"), |_| FlexDirection::RowReverse),
            map(tag("default"), |_| FlexDirection::DEFAULT),
        )),
    )(input)
}

fn parse_flex_wrap<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], FlexWrap, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "flex_wrap has no valid value. Try `wrap` `no_wrap` `wrap_reverse`",
        alt((
            map(tag("wrap"), |_| FlexWrap::Wrap),
            map(tag("no_wrap"), |_| FlexWrap::NoWrap),
            map(tag("wrap_reverse"), |_| FlexWrap::WrapReverse),
        )),
    )(input)
}

fn as_string<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], String, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    map(rest, |v| String::from_utf8_lossy(v).to_string())(input)
}

fn as_string_list<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Vec<String>, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    map(
        separated_list1(tag(","), take_while1(|b: u8| b != b',' && b != b'"')),
        |bytes: Vec<&[u8]>| {
            bytes
                .iter()
                .map(|b| String::from_utf8_lossy(b).to_string())
                .collect::<Vec<_>>()
        },
    )(input)
}

// parse xml prefix
fn parse_prefix0<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Option<&'a [u8]>, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    match terminated(take_snake::<E>, tag(":"))(input) {
        Ok((input, prefix)) => Ok((input, Some(prefix))),
        Err(_) => Ok((input, None)),
    }
}

// parses snake case identifier
fn take_snake<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], &'a [u8], E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    take_while1(|b: u8| b.is_ascii_alphabetic() || b == b'_')(input)
}

fn take_identifier_starting_with_letter<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], &'a [u8], E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    recognize(pair(
        take_while1(|b: u8| b.is_ascii_alphabetic() || b == b'_'),
        take_while(|b: u8| b.is_ascii_alphanumeric() || b == b'_'),
    ))(input)
}

fn parse_image_scale_mode<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], NodeImageMode, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "image_scale has no valid value. Try `10px tiled(1) tiled(1) 1` for nine slice or `true true 1` for tiled mode",
        alt((
            map(tag("auto"),|_| NodeImageMode::Auto),
            map(tag("stretch"),|_| NodeImageMode::Stretch),
            parse_image_tile,
            parse_image_slice
            )),
    )(input)
}

fn parse_direction<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], AnimationDirection, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "direction has no valid value. Try `forward` `reverse` `alternate_forward` `alternate_reverse`",
        alt((
            map(tag("forward"), |_| AnimationDirection::Forward),
            map(tag("reverse"), |_| AnimationDirection::Reverse),
            map(tag("alternate_forward"), |_| {
                AnimationDirection::AlternateForward
            }),
            map(tag("alternate_reverse"), |_| {
                AnimationDirection::AlternateReverse
            }),
        )),
    )(input)
}

fn parse_dimensions<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], UVec2, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "dimension has no valid value. Try `(32, 32)` or `32`",
        alt((
            // (10, 10)
            complete(map(preceded(multispace0, parse_uvec2), |val| val)),
            // 10
            complete(map(preceded(multispace0, parse_number), |val| {
                UVec2::new(val as u32, val as u32)
            })),
        )),
    )(input)
}

fn parse_atlas<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Option<Atlas>, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "image_atlas has no valid value. Try `(32, 32) 1 7 p(0, 0) o(0, 0)`",
        map(
            tuple((
                preceded(multispace0, parse_dimensions),
                preceded(multispace0, parse_number),
                preceded(multispace0, parse_number),
                opt(preceded(tuple((multispace0, char('p'))), parse_dimensions)),
                opt(preceded(tuple((multispace0, char('o'))), parse_dimensions)),
            )),
            |(size, columns, rows, padding, offset)| {
                Some(Atlas {
                    size,
                    columns: columns as u32,
                    rows: rows as u32,
                    padding,
                    offset,
                })
            },
        ),
    )(input)
}

// 10px tiled tiled 1
fn parse_image_slice<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], NodeImageMode, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, (border, x, y, s)) = tuple((
        preceded(multispace0, parse_border_rect),
        preceded(multispace0, parse_slice_scale),
        preceded(multispace0, parse_slice_scale),
        preceded(multispace0, parse_float),
    ))(input)?;

    Ok((
        input,
        NodeImageMode::Sliced(TextureSlicer {
            border,
            center_scale_mode: x,
            sides_scale_mode: y,
            max_corner_scale: s,
        }),
    ))
}

fn parse_image_tile<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], NodeImageMode, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, (x, y, s)) = tuple((
        preceded(multispace0, parse_bool),
        preceded(multispace0, parse_bool),
        preceded(multispace0, parse_float),
    ))(input)?;

    Ok((
        input,
        NodeImageMode::Tiled {
            tile_x: x,
            tile_y: y,
            stretch_value: s,
        },
    ))
}

fn parse_bool<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], bool, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Not a valid bool, try `true` `false`",
        alt((map(tag("true"), |_| true), map(tag("false"), |_| false))),
    )(input)
}

// 10px 10px color
fn parse_outline<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Outline, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, (width, offset, color)) = context(
        "Is not a valid outline, try `(width) (offset) (color)`",
        tuple((
            preceded(multispace0, parse_val),
            preceded(multispace0, parse_val),
            preceded(multispace0, parse_color),
        )),
    )(input)?;

    Ok((
        input,
        Outline {
            width,
            offset,
            color,
        },
    ))
}

// stretch
// tile(1)
fn parse_slice_scale<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], SliceScaleMode, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    alt((parse_stretch, parse_tile))(input)
}

fn parse_stretch<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], SliceScaleMode, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    map(tag("stretch"), |_| SliceScaleMode::Stretch)(input)
}

fn parse_tile<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], SliceScaleMode, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    map(
        tuple((tag("tile"), delimited(tag("("), parse_float, tag(")")))),
        |(_, v)| SliceScaleMode::Tile { stretch_value: v },
    )(input)
}

/// convert string values to [UiRect]
/// 20px/% single
/// 10px/% 10px axis
/// 10px 10px 10px 10px rect
fn parse_ui_rect<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], UiRect, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "is not a valid `UiRect`, try  all:`10px` axis:`10px 10px` full: `10px 10px 10px 10px`",
        alt((
            // 10px 10px 10px 10px
            complete(map(
                tuple((
                    preceded(multispace0, parse_val),
                    preceded(multispace0, parse_val),
                    preceded(multispace0, parse_val),
                    preceded(multispace0, parse_val),
                )),
                |(top, right, bottom, left)| UiRect {
                    left,
                    right,
                    top,
                    bottom,
                },
            )),
            // 10px 10px
            complete(map(
                tuple((
                    preceded(multispace0, parse_val),
                    preceded(multispace0, parse_val),
                )),
                |(x, y)| UiRect::axes(x, y),
            )),
            // 10px
            complete(map(preceded(multispace0, parse_val), |all| {
                UiRect::all(all)
            })),
        )),
    )(input)
}

/// convert string values to [BorderRadius]
/// 10px/% single
/// 10px/% 10px axis
/// 10px 10px 10px 10px rect
/// `10px 10px / 5px 5px` horizontal / vertical corner lists
fn parse_border_radius<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], BorderRadius, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    terminated(
        context(
            "is not a valid `BorderRadius`, try all:`10px` axis:`10px 10px` full:`10px 10px 10px 10px` elliptical:`10px 10px / 5px 5px`",
            alt((
                // 10px 10px / 5px 5px
                complete(map(
                    tuple((parse_ui_rect, preceded(tag("/"), parse_ui_rect))),
                    |(horizontal, vertical)| BorderRadius {
                        top_left: CornerRadius::new(horizontal.top, vertical.top),
                        top_right: CornerRadius::new(horizontal.right, vertical.right),
                        bottom_right: CornerRadius::new(horizontal.bottom, vertical.bottom),
                        bottom_left: CornerRadius::new(horizontal.left, vertical.left),
                    },
                )),
                // 10px
                complete(map(parse_ui_rect, |rect| BorderRadius {
                    top_left: rect.top.into(),
                    top_right: rect.right.into(),
                    bottom_right: rect.bottom.into(),
                    bottom_left: rect.left.into(),
                })),
            )),
        ),
        pair(multispace0, eof),
    )(input)
}

/// Convert string values to [BorderRect]
/// Valid options:
/// - 10px - all sides
/// - 10px 10px - horizontal vertical
/// - 10px 10px 10px 10px - top right bottom left
fn parse_border_rect<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], BorderRect, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "is not a valid `BorderRect`, try  all:`10px` axis:`10px 10px` full: `10px 10px 10px 10px`",
        alt((
            // 10px 10px 10px 10px
            complete(map(
                tuple((
                    preceded(multispace0, parse_px),
                    preceded(multispace0, parse_px),
                    preceded(multispace0, parse_px),
                    preceded(multispace0, parse_px),
                )),
                |(top, right, bottom, left)| BorderRect {
                    min_inset: Vec2::new(left, top),
                    max_inset: Vec2::new(right, bottom),
                },
            )),
            // 10px 10px
            complete(map(
                tuple((
                    preceded(multispace0, parse_px),
                    preceded(multispace0, parse_px),
                )),
                |(x, y)| BorderRect::axes(x, y),
            )),
            // 10px
            complete(map(preceded(multispace0, parse_px), |all| {
                BorderRect::all(all)
            })),
        )),
    )(input)
}

/// A simple [bevy::math::Rect]
/// `(10,10)(10,10)`
fn parse_rect<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Rect, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid `Rect`, try `(float,float)(float,float)` -> min max",
        map(
            tuple((
                preceded(multispace0, parse_vec2),
                preceded(multispace0, parse_vec2),
            )),
            |(min, max)| Rect::from_corners(min, max),
        ),
    )(input)
}

/// A simple [bevy::math::Vec2]
/// `(10.2,10.1)`
fn parse_vec2<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Vec2, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid Vec2, try `(float,float)`",
        map(
            delimited(
                tag("("),
                tuple((
                    preceded(multispace0, parse_float),
                    preceded(tag(","), preceded(multispace0, parse_float)),
                )),
                tag(")"),
            ),
            |(x, y)| Vec2::new(x, y),
        ),
    )(input)
}

/// A simple [alloc::vec::Vec]
/// `(10.2,10.1)`
fn parse_number_vec<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Vec<i64>, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (_, val_str) = parse_str(input)?;

    let vals = val_str
        .split(',')
        .filter_map(|s| s.trim().parse::<i64>().ok())
        .collect();

    Ok((input, vals))
}

/// A simple [glam::u32::UVec2]
/// `(10,10)`
fn parse_uvec2<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], UVec2, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid Vec2, try `(u32,u32)`",
        map(
            delimited(
                tag("("),
                tuple((
                    preceded(multispace0, parse_number),
                    preceded(tag(","), preceded(multispace0, parse_number)),
                )),
                tag(")"),
            ),
            |(x, y)| UVec2::new(x as u32, y as u32),
        ),
    )(input)
}

// grid_template_rows="auto 10% 10%"
fn parse_grid_track<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], GridTrack, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, track) = context(
        "Is not a valid `GriTrack`, try `(float/int) + px/%/fr/flex/em/rem/vh/vw/vmin/vmax` or `auto`, `min`, `max`, `minmax(min, max)`",
        delimited(
            multispace0,
            alt((
                parse_grid_track_minmax,
                map(tag("auto"), |_| GridTrack::auto()),
                map(tag("min"), |_| GridTrack::min_content()),
                map(tag("max"), |_| GridTrack::max_content()),
                map(tuple((parse_unit_float, tag("em"))), |(val, _)| GridTrack::em(val)),
                map(tuple((parse_unit_float, tag("rem"))), |(val, _)| GridTrack::rem(val)),
                map(tuple((float, tag("px"))), |(val, _)| GridTrack::px(val)),
                map(tuple((float, tag("%"))), |(val, _)| GridTrack::percent(val)),
                map(tuple((float, tag("fr"))), |(val, _)| GridTrack::fr(val)),
                map(tuple((float, tag("flex"))), |(val, _)| GridTrack::flex(val)),
                map(tuple((float, tag("vh"))), |(val, _)| GridTrack::vh(val)),
                map(tuple((float, tag("vw"))), |(val, _)| GridTrack::vw(val)),
                map(tuple((float, tag("vmin"))), |(val, _)| GridTrack::vmin(val)),
                map(tuple((float, tag("vmax"))), |(val, _)| GridTrack::vmax(val)),
            )),
            multispace0,
        ),
    )(input)?;

    Ok((input, track))
}

// minmax(1rem, 10em)
// minmax(auto, 5fr)
fn parse_grid_track_minmax<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], GridTrack, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid `minmax` track, try `minmax(min, max)` with (float/int) + px/%/em/rem/vh/vw/vmin/vmax or `auto`, `min`, `max`",
        map(
            preceded(
                tag("minmax"),
                delimited(
                    tag("("),
                    tuple((
                        preceded(multispace0, parse_track_min_sizing),
                        preceded(
                            tuple((multispace0, tag(","), multispace0)),
                            parse_track_max_sizing,
                        ),
                    )),
                    preceded(multispace0, tag(")")),
                ),
            ),
            |(min, max)| GridTrack::minmax(min, max),
        ),
    )(input)
}

fn parse_track_min_sizing<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], MinTrackSizingFunction, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    alt((
        map(tag("auto"), |_| MinTrackSizingFunction::Auto),
        map(tag("min"), |_| MinTrackSizingFunction::MinContent),
        map(tag("max"), |_| MinTrackSizingFunction::MaxContent),
        map(tuple((parse_unit_float, tag("em"))), |(val, _)| {
            MinTrackSizingFunction::Em(val)
        }),
        map(tuple((parse_unit_float, tag("rem"))), |(val, _)| {
            MinTrackSizingFunction::Rem(val)
        }),
        map(tuple((float, tag("px"))), |(val, _)| {
            MinTrackSizingFunction::Px(val)
        }),
        map(tuple((float, tag("%"))), |(val, _)| {
            MinTrackSizingFunction::Percent(val)
        }),
        map(tuple((float, tag("vh"))), |(val, _)| {
            MinTrackSizingFunction::Vh(val)
        }),
        map(tuple((float, tag("vw"))), |(val, _)| {
            MinTrackSizingFunction::Vw(val)
        }),
        map(tuple((float, tag("vmin"))), |(val, _)| {
            MinTrackSizingFunction::VMin(val)
        }),
        map(tuple((float, tag("vmax"))), |(val, _)| {
            MinTrackSizingFunction::VMax(val)
        }),
    ))(input)
}

fn parse_track_max_sizing<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], MaxTrackSizingFunction, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    alt((
        map(tag("auto"), |_| MaxTrackSizingFunction::Auto),
        map(tag("min"), |_| MaxTrackSizingFunction::MinContent),
        map(tag("max"), |_| MaxTrackSizingFunction::MaxContent),
        map(tuple((parse_unit_float, tag("em"))), |(val, _)| {
            MaxTrackSizingFunction::Em(val)
        }),
        map(tuple((parse_unit_float, tag("rem"))), |(val, _)| {
            MaxTrackSizingFunction::Rem(val)
        }),
        map(tuple((float, tag("px"))), |(val, _)| {
            MaxTrackSizingFunction::Px(val)
        }),
        map(tuple((float, tag("%"))), |(val, _)| {
            MaxTrackSizingFunction::Percent(val)
        }),
        map(tuple((float, tag("fr"))), |(val, _)| {
            MaxTrackSizingFunction::Fraction(val)
        }),
        map(tuple((float, tag("flex"))), |(val, _)| {
            MaxTrackSizingFunction::Fraction(val)
        }),
        map(tuple((float, tag("vh"))), |(val, _)| {
            MaxTrackSizingFunction::Vh(val)
        }),
        map(tuple((float, tag("vw"))), |(val, _)| {
            MaxTrackSizingFunction::Vw(val)
        }),
        map(tuple((float, tag("vmin"))), |(val, _)| {
            MaxTrackSizingFunction::VMin(val)
        }),
        map(tuple((float, tag("vmax"))), |(val, _)| {
            MaxTrackSizingFunction::VMax(val)
        }),
    ))(input)
}

// (5, auto)
// (2, 150px)
// minmax(1rem, 10em)
fn parse_grid_track_repeated<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], RepeatedGridTrack, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    alt((
        parse_grid_track_repeated_counted,
        preceded(
            multispace0,
            map(parse_grid_track_minmax, RepeatedGridTrack::from),
        ),
    ))(input)
}

fn parse_grid_track_repeated_counted<'a, E>(
    input: &'a [u8],
) -> IResult<&'a [u8], RepeatedGridTrack, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, (_, repeat, _, value, _)) = context(
        "`RepeatedGridTrack` syntax error, try `(repeats, size)`",
        tuple((
            preceded(multispace0, tag("(")),
            preceded(
                multispace0,
                map(parse_number, |n| u16::try_from(n).unwrap_or_default()),
            ),
            preceded(multispace0, tag(",")),
            preceded(multispace0, take_until(")")),
            preceded(multispace0, tag(")")),
        )),
    )(input)?;

    let (_, track): (&[u8], RepeatedGridTrack) = context(
        "Is not a valid `RepeatedGridTrack`, try `(float/int) + px/%/fr/flex/em/rem/vh/vw/vmin/vmax` or `auto`, `min`, `max`",
        alt((
            map(tag("auto"), |_| {
                RepeatedGridTrack::auto::<RepeatedGridTrack>(repeat)
            }),
            map(tag("min"), |_| RepeatedGridTrack::min_content(repeat)),
            map(tag("max"), |_| RepeatedGridTrack::max_content(repeat)),
            map(tuple((parse_unit_float, tag("em"))), |(val, _)| {
                RepeatedGridTrack::em(repeat, val)
            }),
            map(tuple((parse_unit_float, tag("rem"))), |(val, _)| {
                RepeatedGridTrack::rem(repeat, val)
            }),
            map(tuple((float, tag("px"))), |(val, _)| {
                RepeatedGridTrack::px(repeat, val)
            }),
            map(tuple((float, tag("%"))), |(val, _)| {
                RepeatedGridTrack::percent(repeat, val)
            }),
            map(tuple((float, tag("fr"))), |(val, _)| {
                RepeatedGridTrack::fr(repeat, val)
            }),
            map(tuple((float, tag("flex"))), |(val, _)| {
                RepeatedGridTrack::flex(repeat, val)
            }),
            map(tuple((float, tag("vh"))), |(val, _)| {
                RepeatedGridTrack::vh(repeat, val)
            }),
            map(tuple((float, tag("vw"))), |(val, _)| {
                RepeatedGridTrack::vw(repeat, val)
            }),
            map(tuple((float, tag("vmin"))), |(val, _)| {
                RepeatedGridTrack::vmin(repeat, val)
            }),
            map(tuple((float, tag("vmax"))), |(val, _)| {
                RepeatedGridTrack::vmax(repeat, val)
            }),
        )),
    )(value)?;

    Ok((input, track))
}

fn parse_auto_flow<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], GridAutoFlow, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid `GridAutoFlow`, try `row` `column` `row_dense` `column_dense`",
        delimited(
            multispace0,
            alt((
                map(tag("row"), |_| GridAutoFlow::Row),
                map(tag("column"), |_| GridAutoFlow::Column),
                map(tag("row_dense"), |_| GridAutoFlow::RowDense),
                map(tag("column_dense"), |_| GridAutoFlow::ColumnDense),
            )),
            multispace0,
        ),
    )(input)
}

fn parse_str<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], &'a str, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    match std::str::from_utf8(input) {
        Ok(str) => Ok(("".as_bytes(), str)),
        Err(_) => Err(nom::Err::Error(E::from_error_kind(
            input,
            nom::error::ErrorKind::MapRes,
        ))),
    }
}

fn parse_number<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], i64, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, num_bytes) =
        take_while(|u: u8| u.is_ascii_alphanumeric() || u == b'-' || u == b'+')(input)?;

    let (_, str) = parse_str(num_bytes)?;

    match str.parse::<i64>() {
        Ok(num) => Ok((input, num)),
        Err(_) => Err(nom::Err::Error(E::from_error_kind(
            input,
            nom::error::ErrorKind::MapRes,
        ))),
    }
}

// auto
// start_span(5,5)
// end_span(5,5)
fn parse_grid_placement<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], GridPlacement, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, _) = multispace0(input)?;
    let (input, ident) = take_while1(|b: u8| b != b'(' && b != b'"')(input)?;
    match ident {
        b"auto" => Ok((input, GridPlacement::auto())),
        // span(5)
        b"span" => map(
            delimited(
                tag("("),
                delimited(
                    multispace0,
                    map(parse_number, |i| u16::try_from(i).unwrap_or_default()),
                    multispace0,
                ),
                tag(")"),
            ),
            |v| GridPlacement::span(v),
        )(input),
        // end(5)
        b"end" => map(
            delimited(
                tag("("),
                delimited(
                    multispace0,
                    map(parse_number, |i| i16::try_from(i).unwrap_or_default()),
                    multispace0,
                ),
                tag(")"),
            ),
            |v| GridPlacement::end(v),
        )(input),
        // start(5)
        b"start" => map(
            delimited(
                tag("("),
                delimited(
                    multispace0,
                    map(parse_number, |i| i16::try_from(i).unwrap_or_default()),
                    multispace0,
                ),
                tag(")"),
            ),
            |v| GridPlacement::start(v),
        )(input),
        // start_span(5,5)
        b"start_span" => map(
            delimited(
                tag("("),
                tuple((
                    delimited(
                        multispace0,
                        map(parse_number, |i| i16::try_from(i).unwrap_or_default()),
                        multispace0,
                    ),
                    tag(","),
                    delimited(
                        multispace0,
                        map(parse_number, |i| u16::try_from(i).unwrap_or_default()),
                        multispace0,
                    ),
                )),
                tag(")"),
            ),
            |(a, _, b)| GridPlacement::start_span(a, b),
        )(input),
        // end_span(5,5)
        b"end_span" => map(
            delimited(
                tag("("),
                tuple((
                    delimited(
                        multispace0,
                        map(parse_number, |i| i16::try_from(i).unwrap_or_default()),
                        multispace0,
                    ),
                    tag(","),
                    delimited(
                        multispace0,
                        map(parse_number, |i| u16::try_from(i).unwrap_or_default()),
                        multispace0,
                    ),
                )),
                tag(")"),
            ),
            |(a, _, b)| GridPlacement::end_span(a, b),
        )(input),
        _ => {
            let err = E::from_error_kind(ident, ErrorKind::NoneOf);
            Err(nom::Err::Failure(E::add_context(
                input,
                "Not a valid `GridPlacement` span",
                err,
            )))
        }
    }
}

/// 10px 10%
fn parse_val<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Val, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "cannot be parsed as `Val`, expected number + `px`/`%`/`vw`/`vh`/`vmin`/`vmax`/`em`/`rem`",
        delimited(
            multispace0,
            alt((
                map(tag("auto"), |_| Val::Auto),
                map(tuple((parse_unit_float, tag("em"))), |(val, _)| {
                    Val::Em(val)
                }),
                map(tuple((parse_unit_float, tag("rem"))), |(val, _)| {
                    Val::Rem(val)
                }),
                map(tag("0"), |_| Val::Px(0.)),
                map(tuple((float, tag("px"))), |(val, _)| Val::Px(val)),
                map(tuple((float, tag("%"))), |(val, _)| Val::Percent(val)),
                map(tuple((float, tag("vw"))), |(val, _)| Val::Vw(val)),
                map(tuple((float, tag("vh"))), |(val, _)| Val::Vh(val)),
                map(tuple((float, tag("vmin"))), |(val, _)| Val::VMin(val)),
                map(tuple((float, tag("vmax"))), |(val, _)| Val::VMax(val)),
            )),
            multispace0,
        ),
    )(input)
}

fn parse_px<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], f32, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    terminated(parse_float, tag("px"))(input)
}

/// 20
/// 24px
/// 1.5rem
/// 3vw
fn parse_font_size<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], FontSize, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "cannot be parsed as `FontSize`, expected bare number (px) or number + `px`/`rem`/`vw`/`vh`/`vmin`/`vmax`; em is not supported: bevy has no node-relative font size",
        terminated(
            alt((
                map(tuple((float, tag("px"))), |(val, _)| FontSize::Px(val)),
                map(tuple((float, tag("rem"))), |(val, _)| FontSize::Rem(val)),
                map(tuple((float, tag("vw"))), |(val, _)| FontSize::Vw(val)),
                map(tuple((float, tag("vh"))), |(val, _)| FontSize::Vh(val)),
                map(tuple((float, tag("vmin"))), |(val, _)| FontSize::VMin(val)),
                map(tuple((float, tag("vmax"))), |(val, _)| FontSize::VMax(val)),
                map(parse_float, FontSize::Px),
            )),
            pair(multispace0, eof),
        ),
    )(input)
}

/// 1.4
/// 24px
fn parse_line_height<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], LineHeight, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "cannot be parsed as `LineHeight`, expected bare number (font relative) or number + `px`",
        terminated(
            alt((
                map(terminated(parse_float, tag("px")), LineHeight::Px),
                map(parse_float, LineHeight::RelativeToFont),
            )),
            pair(multispace0, eof),
        ),
    )(input)
}

/// 2px
/// 0.05rem
fn parse_letter_spacing<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], LetterSpacing, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "cannot be parsed as `LetterSpacing`, expected number + `px`/`rem`",
        terminated(
            alt((
                map(terminated(parse_float, tag("px")), LetterSpacing::Px),
                map(terminated(parse_float, tag("rem")), LetterSpacing::Rem),
            )),
            pair(multispace0, eof),
        ),
    )(input)
}

/// 700
fn parse_font_weight<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], FontWeight, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let original = input;
    let (input, num) = context(
        "cannot be parsed as `FontWeight`, expected integer in 1..=1000",
        terminated(parse_number, pair(multispace0, eof)),
    )(input)?;

    match u16::try_from(num) {
        Ok(weight) if (1..=1000).contains(&weight) => Ok((input, FontWeight(weight))),
        _ => {
            let err = E::from_error_kind(original, ErrorKind::Verify);
            Err(nom::Err::Error(E::add_context(
                original,
                "Not a valid `FontWeight`, must be in 1..=1000",
                err,
            )))
        }
    }
}

/// normal
/// italic
/// oblique
fn parse_font_style<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], FontStyle, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid `FontStyle`, try `normal`, `italic`, `oblique`",
        terminated(
            alt((
                map(tag("normal"), |_| FontStyle::Normal),
                map(tag("italic"), |_| FontStyle::Italic),
                map(tag("oblique"), |_| FontStyle::Oblique(None)),
            )),
            pair(multispace0, eof),
        ),
    )(input)
}

// 100ms
// 3s
fn parse_delay<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], f32, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "Is not a valid delay, try `(float/int)s/ms`",
        alt((
            map(terminated(parse_float, tag("s")), |v| v),
            map(terminated(parse_float, tag("ms")), |v| v / 1000.),
            map(parse_float, |v| v),
        )),
    )(input)
}

#[cfg(feature = "picking")]
fn parse_pickable<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], (bool, bool), E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "is not valid pickable `should_block_lower: bool is_hoverable: bool`.
                 Try `true false` to make blocking inactive object or `false true` to make object picking-transparent",
        tuple((
            preceded(multispace0, parse_bool),
            preceded(multispace0, parse_bool),
        )),
    )(input)
}

// rgb(1,1,1)
// rgba(1,1,1,1)
// #000000
// #FFF
#[rustfmt::skip]
fn parse_color<'a,E>(input: &'a [u8]) -> IResult<&'a [u8], Color,E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context("is not a valid color",
    delimited(
        multispace0,
        alt((
            parse_rgba_color,
            parse_rgb_color,
            color_hex8_parser,
            color_hex6_parser,
            color_hex4_parser,
            color_hex3_parser,
        )),
        multispace0,
    ))(input)
}

fn parse_text_layout<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], TextLayout, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, (justify, _, linebreak)) = context(
        "Is not a valid `TextLayout`, try `layout-Value linerbreak-Value`",
        tuple((parse_justify_text, multispace0, parse_linerbreak)),
    )(input)?;

    Ok((input, TextLayout::new(justify, linebreak)))
}

fn parse_justify_text<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Justify, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "is not a valid justify text",
        alt((
            map(tag("left"), |_| Justify::Left),
            map(tag("center"), |_| Justify::Center),
            map(tag("justified"), |_| Justify::Justified),
            map(tag("right"), |_| Justify::Right),
        )),
    )(input)
}

fn parse_linerbreak<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], LineBreak, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    context(
        "is not a valid justify text",
        alt((
            map(tag("any_character"), |_| LineBreak::AnyCharacter),
            map(tag("no_wrap"), |_| LineBreak::NoWrap),
            map(tag("word_boundary"), |_| LineBreak::WordBoundary),
            map(tag("word_or_character"), |_| LineBreak::WordOrCharacter),
        )),
    )(input)
}
/*
alt((map(tuple((float, tag("px"))), |(_, _)| {
                TextLayout::new(JustifyText::Left, LineBreak::AnyCharacter)
            }),)),
*/
// rgba(1,1,1,1)
fn parse_rgba_color<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Color, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, _) = tag("rgba")(input)?;

    let (input, (r, _, g, _, b, _, a)) = delimited(
        tag("("),
        tuple((float, tag(","), float, tag(","), float, tag(","), float)),
        tag(")"),
    )(input)?;

    Ok((input, Color::linear_rgba(r, g, b, a)))
}

// rgb(1,1,1)
fn parse_rgb_color<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Color, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, _) = tag("rgb")(input)?;

    let (input, (r, _, g, _, b)) = delimited(
        tag("("),
        tuple((float, tag(","), float, tag(","), float)),
        tag(")"),
    )(input)?;

    Ok((input, Color::linear_rgb(r, g, b)))
}

// #FFFFFFFF (with alpha)
fn color_hex8_parser<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Color, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, _) = tag("#")(input)?;

    if input.len() != 8 {
        return Err(nom::Err::Error(E::from_error_kind(
            input,
            nom::error::ErrorKind::LengthValue,
        )));
    }

    let (input, (r, g, b, a)) = tuple((hex_byte, hex_byte, hex_byte, hex_byte))(input)?;
    Ok((
        input,
        Color::LinearRgba(Color::srgba_u8(r, g, b, a).to_linear()),
    ))
}

// #FFFFFF
fn color_hex6_parser<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Color, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, _) = tag("#")(input)?;

    if input.len() != 6 {
        return Err(nom::Err::Error(E::from_error_kind(
            input,
            nom::error::ErrorKind::LengthValue,
        )));
    }

    let (input, (r, g, b)) = tuple((hex_byte, hex_byte, hex_byte))(input)?;
    Ok((
        input,
        Color::LinearRgba(Color::srgb_u8(r, g, b).to_linear()),
    ))
}

// #FFFF (with alpha)
fn color_hex4_parser<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Color, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, _) = tag("#")(input)?;

    if input.len() != 4 {
        return Err(nom::Err::Error(E::from_error_kind(
            input,
            nom::error::ErrorKind::LengthValue,
        )));
    }

    let (input, (r, g, b, a)) = tuple((hex_nib, hex_nib, hex_nib, hex_nib))(input)?;
    Ok((
        input,
        Color::LinearRgba(Color::srgba_u8(r, g, b, a).to_linear()),
    ))
}

// short
// #FFF
fn color_hex3_parser<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], Color, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (input, _) = tag("#")(input)?;

    if input.len() != 3 {
        return Err(nom::Err::Error(nom::error::make_error(
            input,
            nom::error::ErrorKind::LengthValue,
        )));
    }

    let (input, (r, g, b)) = tuple((hex_nib, hex_nib, hex_nib))(input)?;
    Ok((
        input,
        Color::LinearRgba(Color::srgb_u8(r, g, b).to_linear()),
    ))
}

/// FF
fn hex_byte<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], u8, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    map_parser(take_while_m_n(2, 2, is_hex_digit), from_hex_byte)(input)
}

/// F
fn hex_nib<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], u8, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    map_parser(take_while_m_n(1, 1, is_hex_digit), from_hex_nib)(input)
}

fn is_hex_digit(c: u8) -> bool {
    c.is_ascii_hexdigit()
}

/// FF -> u8
fn from_hex_byte<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], u8, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let (_, str) = parse_str(input)?;
    match u8::from_str_radix(format!("{}", str).as_str(), 16) {
        Ok(byte) => Ok(("".as_bytes(), byte)),
        Err(_) => Err(nom::Err::Error(E::from_error_kind(
            input,
            nom::error::ErrorKind::MapRes,
        ))),
    }
}

/// F -> u8
fn from_hex_nib<'a, E>(input: &'a [u8]) -> IResult<&'a [u8], u8, E>
where
    E: ParseError<&'a [u8]> + ContextError<&'a [u8]>,
{
    let map_res_error =
        || nom::Err::Error(E::from_error_kind(input, nom::error::ErrorKind::MapRes));
    let str = std::str::from_utf8(input).map_err(|_| map_res_error())?;
    match u8::from_str_radix(format!("{}{}", str, str).as_str(), 16) {
        Ok(byte) => Ok(("".as_bytes(), byte)),
        Err(_) => Err(map_res_error()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::VerboseHtmlError;
    use nom::error::{VerboseError, VerboseErrorKind};
    use test_case::test_case;

    #[test_case("#FFFFFFFF", Color::WHITE)]
    #[test_case("#FFFFFF", Color::WHITE)]
    #[test_case("#FFFF", Color::WHITE)]
    #[test_case("#FFF", Color::WHITE)]
    #[test_case("rgb(1,1,1)", Color::WHITE)]
    #[test_case("rgba(1,1,1,1)", Color::WHITE)]
    fn test_color(input: &str, expected: Color) {
        let result = parse_color::<nom::error::Error<_>>(input.as_bytes());
        assert_eq!(Ok(("".as_bytes(), expected)), result);
    }

    #[test_case("0", Val::Px(0.))]
    #[test_case("20vw", Val::Vw(20.))]
    #[test_case("20%", Val::Percent(20.))]
    #[test_case("20vh", Val::Vh(20.))]
    #[test_case("20px", Val::Px(20.))]
    #[test_case("20vmin", Val::VMin(20.))]
    #[test_case("20vmax", Val::VMax(20.))]
    #[test_case("2em", Val::Em(2.))]
    #[test_case("1.5rem", Val::Rem(1.5))]
    fn test_value(input: &str, expected: Val) {
        let result = parse_val::<nom::error::Error<_>>(input.as_bytes());
        assert_eq!(Ok(("".as_bytes(), expected)), result);
    }

    #[test_case("auto", GridPlacement::auto())]
    #[test_case("end_span(5,50)", GridPlacement::end_span(5, 50))]
    #[test_case("start_span(-5, 5)", GridPlacement::start_span(-5,5))]
    #[test_case("span( 55  )", GridPlacement::span(55))]
    #[test_case("span(5)", GridPlacement::span(5))]
    fn test_grid_placement(input: &str, expected: GridPlacement) {
        match parse_grid_placement::<VerboseHtmlError>(&input.as_bytes()) {
            Ok((rem, grid)) => {
                assert_eq!(expected, grid);
                assert_eq!(rem.len(), 0);
            }
            Err(_err) => {
                assert!(false, "");
            }
        };
    }

    #[test_case("min max auto", vec![GridTrack::min_content(), GridTrack::max_content(), GridTrack::auto()])]
    #[test_case("50% auto   8fr   ", vec![GridTrack::percent(50.), GridTrack::auto(), GridTrack::fr(8.)])]
    #[test_case("50px       ", vec![GridTrack::px(50.)])]
    #[test_case("5em 2rem", vec![GridTrack::em(5.), GridTrack::rem(2.)])]
    #[test_case("minmax(1rem, 10em)", vec![GridTrack::minmax(MinTrackSizingFunction::Rem(1.), MaxTrackSizingFunction::Em(10.))])]
    fn test_tracks(input: &str, expected: Vec<GridTrack>) {
        let result = many0(parse_grid_track::<nom::error::Error<_>>)(input.as_bytes());
        assert_eq!(Ok(("".as_bytes(), expected)), result);
    }

    #[test_case("(4, 8flex)(1, 50px)", vec![RepeatedGridTrack::flex(4, 8.), RepeatedGridTrack::px(1,50.)])]
    #[test_case("(1, auto)(5, 50fr)", vec![RepeatedGridTrack::auto(1), RepeatedGridTrack::fr(5,50.)])]
    #[test_case("(1, auto)", vec![RepeatedGridTrack::auto(1)])]
    #[test_case("(2, 5em)(1, 4rem)", vec![RepeatedGridTrack::em(2, 5.), RepeatedGridTrack::rem(1, 4.)])]
    fn test_repeat_tracks(input: &str, expected: Vec<RepeatedGridTrack>) {
        match many0(parse_grid_track_repeated::<VerboseHtmlError>)(input.as_bytes()) {
            Ok((rem, grid)) => {
                assert_eq!(expected, grid);
                assert_eq!(rem.len(), 0);
            }
            Err(_err) => {
                assert!(false, "");
            }
        }
    }

    #[test]
    fn test_repeat_tracks_minmax() {
        let expected = vec![RepeatedGridTrack::from(GridTrack::minmax::<GridTrack>(
            MinTrackSizingFunction::Rem(1.),
            MaxTrackSizingFunction::Em(10.),
        ))];
        match many0(parse_grid_track_repeated::<nom::error::Error<_>>)(b"minmax(1rem, 10em) auto") {
            Ok((_rem, grid)) => assert_eq!(expected, grid),
            Err(_err) => {
                assert!(false, "");
            }
        }
    }

    #[test_case("20px", UiRect::all(Val::Px(20.)))]
    #[test_case("20px 10px", UiRect::axes(Val::Px(20.), Val::Px(10.)))]
    #[test_case(
        "5px 10px 5% 6px",
        UiRect{ top:Val::Px(5.), right: Val::Px(10.), bottom: Val::Percent(5.), left: Val::Px(6.)}
    )]
    #[test_case("2em", UiRect::all(Val::Em(2.)))]
    #[test_case("0.5em 1rem", UiRect::axes(Val::Em(0.5), Val::Rem(1.)))]
    #[test_case(
        "1em 2rem 3em 4rem",
        UiRect{ top: Val::Em(1.), right: Val::Rem(2.), bottom: Val::Em(3.), left: Val::Rem(4.)}
    )]
    fn test_rect(input: &str, expected: UiRect) {
        let result = parse_ui_rect::<nom::error::Error<_>>(input.as_bytes());
        assert_eq!(Ok(("".as_bytes(), expected)), result);
    }

    #[test_case("10px", BorderRadius {
        top_left: CornerRadius::circular(Val::Px(10.)),
        top_right: CornerRadius::circular(Val::Px(10.)),
        bottom_right: CornerRadius::circular(Val::Px(10.)),
        bottom_left: CornerRadius::circular(Val::Px(10.)),
    })]
    #[test_case("10px 5px", BorderRadius {
        top_left: CornerRadius::circular(Val::Px(5.)),
        top_right: CornerRadius::circular(Val::Px(10.)),
        bottom_right: CornerRadius::circular(Val::Px(5.)),
        bottom_left: CornerRadius::circular(Val::Px(10.)),
    })]
    #[test_case("10px / 4px", BorderRadius {
        top_left: CornerRadius::new(Val::Px(10.), Val::Px(4.)),
        top_right: CornerRadius::new(Val::Px(10.), Val::Px(4.)),
        bottom_right: CornerRadius::new(Val::Px(10.), Val::Px(4.)),
        bottom_left: CornerRadius::new(Val::Px(10.), Val::Px(4.)),
    })]
    #[test_case("10px 5px 8px 6px / 4px 2px 3px 1px", BorderRadius {
        top_left: CornerRadius::new(Val::Px(10.), Val::Px(4.)),
        top_right: CornerRadius::new(Val::Px(5.), Val::Px(2.)),
        bottom_right: CornerRadius::new(Val::Px(8.), Val::Px(3.)),
        bottom_left: CornerRadius::new(Val::Px(6.), Val::Px(1.)),
    })]
    fn test_border_radius(input: &str, expected: BorderRadius) {
        let result = parse_border_radius::<nom::error::Error<_>>(input.as_bytes());
        assert_eq!(Ok(("".as_bytes(), expected)), result);
    }

    #[test]
    fn test_border_radius_dangling_slash_is_error() {
        assert!(parse_border_radius::<nom::error::Error<_>>(b"10px /").is_err());
    }

    #[test_case("20", FontSize::Px(20.))]
    #[test_case("24px", FontSize::Px(24.))]
    #[test_case("1.5rem", FontSize::Rem(1.5))]
    #[test_case("3vw", FontSize::Vw(3.))]
    #[test_case("3vh", FontSize::Vh(3.))]
    #[test_case("3vmin", FontSize::VMin(3.))]
    #[test_case("25 ", FontSize::Px(25.))]
    #[test_case("3vmax", FontSize::VMax(3.))]
    fn test_font_size(input: &str, expected: FontSize) {
        let result = parse_font_size::<nom::error::Error<_>>(input.as_bytes());
        assert_eq!(Ok(("".as_bytes(), expected)), result);
    }

    #[test]
    fn test_font_size_em_is_error() {
        assert!(parse_font_size::<nom::error::Error<_>>(b"2em").is_err());
    }

    #[test_case("1.4", LineHeight::RelativeToFont(1.4))]
    #[test_case("24px", LineHeight::Px(24.))]
    fn test_line_height(input: &str, expected: LineHeight) {
        let result = parse_line_height::<nom::error::Error<_>>(input.as_bytes());
        assert_eq!(Ok(("".as_bytes(), expected)), result);
    }

    #[test]
    fn test_line_height_invalid_is_error() {
        assert!(parse_line_height::<nom::error::Error<_>>(b"1.4em").is_err());
    }

    #[test_case("2px", LetterSpacing::Px(2.))]
    #[test_case("0.05rem", LetterSpacing::Rem(0.05))]
    fn test_letter_spacing(input: &str, expected: LetterSpacing) {
        let result = parse_letter_spacing::<nom::error::Error<_>>(input.as_bytes());
        assert_eq!(Ok(("".as_bytes(), expected)), result);
    }

    #[test]
    fn test_letter_spacing_requires_unit() {
        assert!(parse_letter_spacing::<nom::error::Error<_>>(b"2").is_err());
    }

    #[test_case("700", FontWeight(700))]
    #[test_case("1", FontWeight(1))]
    #[test_case("1000", FontWeight(1000))]
    fn test_font_weight(input: &str, expected: FontWeight) {
        let result = parse_font_weight::<nom::error::Error<_>>(input.as_bytes());
        assert_eq!(Ok(("".as_bytes(), expected)), result);
    }

    #[test]
    fn test_font_weight_out_of_range_is_error() {
        assert!(parse_font_weight::<nom::error::Error<_>>(b"1001").is_err());
    }

    #[test]
    fn test_font_weight_out_of_range_error_has_context() {
        match parse_font_weight::<VerboseError<_>>(b"1001") {
            Err(nom::Err::Error(err)) => {
                assert!(err
                    .errors
                    .iter()
                    .any(|(_, kind)| matches!(kind, VerboseErrorKind::Context(_))));
                assert!(err.errors.iter().any(|(input, _)| !input.is_empty()));
            }
            _ => {
                assert!(false, "");
            }
        }
    }

    #[test_case("normal", FontStyle::Normal)]
    #[test_case("italic", FontStyle::Italic)]
    #[test_case("oblique", FontStyle::Oblique(None))]
    fn test_font_style(input: &str, expected: FontStyle) {
        let result = parse_font_style::<nom::error::Error<_>>(input.as_bytes());
        assert_eq!(Ok(("".as_bytes(), expected)), result);
    }

    #[test]
    fn test_font_style_invalid_is_error() {
        assert!(parse_font_style::<nom::error::Error<_>>(b"slanted").is_err());
    }

    #[test_case(
        "   \n<!-- hello world <button> test thah </button> fdsfsd-->\nok",
        "\nok"
    )]
    #[test_case(r#"  <!-- hello <tag/> <""/>world -->ok"#, "ok")]
    #[test_case("   <!-- hello world -->ok", "ok")]
    fn test_comments(input: &str, expected: &str) {
        assert_eq!(
            expected,
            std::str::from_utf8(comments_trimmed::<VerboseError<_>>(&input.as_bytes())).unwrap()
        );
    }

    #[test_case(r#"    pressed:background="fsdfsf"  pressed:background="fsdfsf"  <!-- test -->    pressed:background="fsdfsf" \n"#)]
    #[test_case(r#"pressed:background="fsdfsf"#)]
    #[test_case(r#"active   =   "hello""#)]
    fn test_parse_xml_attr(input: &str) {
        let (_, _attr) = parse_xml_attr::<nom::error::Error<_>>(input.as_bytes())
            .map_err(|err| err.map_input(|i| std::str::from_utf8(i).unwrap()))
            .unwrap();

        match parse_xml_attr::<VerboseError<_>>(&input.as_bytes()) {
            Ok((_rem, attributes)) => {
                dbg!(attributes);
            }
            Err(_err) => {
                assert!(false, "");
            }
        };

        // dbg!(&attr);
    }

    #[test_case(r#"<node pressed:background="rgb(1,1,1)" active="hello"><text p:hello="sdf">hello</text></node>"#)]
    #[test_case(r#"<slot/>"#)]
    #[test_case(r#"<node pressed:background="rgba(1,1,1,0)" active="hello" />"#)]
    #[test_case(r#"<node><node name="press"></node></node>"#)]
    #[test_case(r#"<property name="press"><property name="press"></property></property>"#)]
    #[test_case(
        r#"
    <node>
        <property this="press">test</property>
        <property this="press">test</property>
        <node></node>
    </node>
    "#
    )]
    fn test_parse_xml_node(input: &str) {
        match parse_xml_node::<VerboseHtmlError>(&input.as_bytes()) {
            Ok((_rem, node)) => {
                dbg!(node);
            }
            Err(_err) => {
                assert!(false, "");
            }
        };
    }

    #[test]
    fn test_parse_xml_node_with_newlines() {
        let input = "
            <text font_size=\"20\" font_color=\"#ffcc00\" margin=\"0 0 15px 0\"
              >Building</text
            >
            ";
        test_parse_xml_node(input);
    }

    #[test_case("../../example/assets/demo/menu.html")]
    #[test_case("../../example/assets/demo/panel.html")]
    #[test_case("../../example/assets/demo/button.html")]
    #[test_case("../../example/assets/demo/card.html")]
    fn test_parse_template_full(file_path: &str) {
        use bevy::asset::{Asset, AssetPath, Handle};
        struct DummyLoaderAdapter;
        impl AssetLoadAdaptor for DummyLoaderAdapter {
            fn load<'a, A: Asset>(&mut self, _path: impl Into<AssetPath<'a>>) -> Handle<A> {
                Handle::default()
            }
        }
        let input = std::fs::read_to_string(file_path).unwrap();
        match parse_template::<crate::error::VerboseHtmlError>(
            input.as_bytes(),
            &mut DummyLoaderAdapter,
        ) {
            Ok((_, node)) => {
                dbg!(node);
            }
            Err(err) => {
                eprintln!("Error: {}", err.to_string());
                assert!(false, "");
            }
        };
    }

    #[test_case(r#"hover:background="{color}""#)]
    #[test_case(r#"pressed:width="10%""#)]
    #[test_case(r#"active:height="10vw""#)]
    #[test_case(r#"tag:internationalization="text""#)]
    #[test_case(r#"tag:i18n="text""#)]
    fn parse_attribute_parts(input: &str) {
        match parse_xml_attr::<nom::error::VerboseError<_>>(input.as_bytes()) {
            Ok((rem, attrs)) => {
                assert_eq!(rem, "".as_bytes());
                dbg!(attrs);
            }
            Err(_err) => {
                assert!(false, "");
            }
        }
    }

    #[test_case("10px" => Some(BorderRect::all(10.0)); "all sides")]
    #[test_case("1px 2px" => Some(BorderRect::axes(1.0, 2.0)); "axis")]
    #[test_case("1px 2px 3px 4px" => Some(BorderRect::from([4.0, 2.0, 1.0, 3.0])); "individual sides")]
    // Invalid formats include any attempts to use a non-pixel unit type:
    #[test_case("10vmax 10%" => None)]
    #[test_case("100vw" => None)]
    #[test_case("10vh 40px 5px 13%" => None)]
    fn test_parse_border_rect(input: &str) -> Option<BorderRect> {
        parse_border_rect::<VerboseError<_>>(input.as_bytes())
            .map(|(_, border)| border)
            .ok()
    }

    // -----------------------------------------------------------------
    // Tests for the shared find_template_var / is_templated / compile_content
    // (all three formerly had hand-rolled duplicate detection logic)
    // -----------------------------------------------------------------

    use crate::build::is_templated;
    use crate::build::TemplateProperties;
    use crate::compile::{compile_content, find_template_var};

    // --- find_template_var ---

    #[test]
    fn find_template_var_simple() {
        let (prefix, var, rest) = find_template_var("{name}").unwrap();
        assert_eq!(prefix, "");
        assert_eq!(var, "name");
        assert_eq!(rest, "");
    }

    #[test]
    fn find_template_var_with_prefix() {
        let (prefix, var, rest) = find_template_var("Hello {world}!").unwrap();
        assert_eq!(prefix, "Hello ");
        assert_eq!(var, "world");
        assert_eq!(rest, "!");
    }

    #[test]
    fn find_template_var_multiple_returns_first() {
        let (prefix, var, rest) = find_template_var("{a} and {b}").unwrap();
        assert_eq!(prefix, "");
        assert_eq!(var, "a");
        assert_eq!(rest, " and {b}");
    }

    #[test]
    fn find_template_var_trims_inner_whitespace() {
        let (_, var, _) = find_template_var("{ padded_key }").unwrap();
        assert_eq!(var, "padded_key");
    }

    #[test]
    fn find_template_var_no_braces_returns_none() {
        assert!(find_template_var("no variables here").is_none());
    }

    #[test]
    fn find_template_var_empty_input_returns_none() {
        assert!(find_template_var("").is_none());
    }

    // --- is_templated ---

    #[test_case("{var}" => true)]
    #[test_case("Hello {name}" => true)]
    #[test_case("plain text" => false)]
    #[test_case("" => false)]
    fn test_is_templated(input: &str) -> bool {
        is_templated(input)
    }

    // --- compile_content ---

    #[test]
    fn compile_content_single_var() {
        let mut props = TemplateProperties::default();
        props.set("name", "Alice");
        assert_eq!(compile_content("{name}", &props), "Alice");
    }

    #[test]
    fn compile_content_var_with_surrounding_text() {
        let mut props = TemplateProperties::default();
        props.set("greeting", "Hi");
        assert_eq!(compile_content("{greeting}, world!", &props), "Hi, world!");
    }

    #[test]
    fn compile_content_multiple_vars() {
        let mut props = TemplateProperties::default();
        props.set("first", "Bevy");
        props.set("second", "HUI");
        assert_eq!(compile_content("{first} + {second}", &props), "Bevy + HUI");
    }

    #[test]
    fn compile_content_missing_var_leaves_empty() {
        let props = TemplateProperties::default();
        // unknown key → contributes empty string; surrounding text is preserved
        assert_eq!(
            compile_content("prefix {unknown} suffix", &props),
            "prefix  suffix"
        );
    }

    #[test]
    fn compile_content_no_vars_returns_input_unchanged() {
        let props = TemplateProperties::default();
        assert_eq!(compile_content("plain text", &props), "plain text");
    }

    // --- parse_uncompiled (exercised via attribute_from_parts) ---

    #[test]
    fn parse_uncompiled_detects_template_variable() {
        use crate::data::Attribute;
        struct DummyLoader;
        impl crate::adaptor::AssetLoadAdaptor for DummyLoader {
            fn load<'a, A: bevy::prelude::Asset>(
                &mut self,
                _path: impl Into<bevy::asset::AssetPath<'a>>,
            ) -> bevy::prelude::Handle<A> {
                bevy::prelude::Handle::default()
            }
        }
        let result = attribute_from_parts::<nom::error::Error<&[u8]>>(
            None,
            b"width",
            b"{my_width}",
            &mut DummyLoader,
        );
        match result.unwrap().1 {
            Attribute::Uncompiled(tokens) => {
                assert_eq!(tokens.ident, "width");
                assert_eq!(tokens.key, "my_width");
                assert!(tokens.prefix.is_none());
            }
            other => panic!("expected Uncompiled, got {:?}", other),
        }
    }

    #[test]
    fn parse_uncompiled_with_hover_prefix() {
        use crate::data::Attribute;
        struct DummyLoader;
        impl crate::adaptor::AssetLoadAdaptor for DummyLoader {
            fn load<'a, A: bevy::prelude::Asset>(
                &mut self,
                _path: impl Into<bevy::asset::AssetPath<'a>>,
            ) -> bevy::prelude::Handle<A> {
                bevy::prelude::Handle::default()
            }
        }
        let result = attribute_from_parts::<nom::error::Error<&[u8]>>(
            Some(b"hover"),
            b"background",
            b"{my_color}",
            &mut DummyLoader,
        );
        match result.unwrap().1 {
            Attribute::Uncompiled(tokens) => {
                assert_eq!(tokens.prefix.as_deref(), Some("hover"));
                assert_eq!(tokens.ident, "background");
                assert_eq!(tokens.key, "my_color");
            }
            other => panic!("expected Uncompiled, got {:?}", other),
        }
    }

    #[test]
    fn parse_uncompiled_literal_value_is_not_a_template() {
        use crate::data::Attribute;
        struct DummyLoader;
        impl crate::adaptor::AssetLoadAdaptor for DummyLoader {
            fn load<'a, A: bevy::prelude::Asset>(
                &mut self,
                _path: impl Into<bevy::asset::AssetPath<'a>>,
            ) -> bevy::prelude::Handle<A> {
                bevy::prelude::Handle::default()
            }
        }
        let result = attribute_from_parts::<nom::error::Error<&[u8]>>(
            None,
            b"width",
            b"100px",
            &mut DummyLoader,
        );
        // A plain literal must not be misidentified as a template variable.
        match result.unwrap().1 {
            Attribute::Style(_) => {}
            other => panic!("expected Style, got {:?}", other),
        }
    }

    #[test_case(r#"10px stretch stretch 1"#)]
    fn test_parse_nine_slice(input: &str) {
        let (_, slice) = parse_image_slice::<nom::error::Error<_>>(input.as_bytes()).unwrap();
        dbg!(slice);
        // let t = TextureSlicer{
        //     border: BorderRect::(Val::Px(10.)),
        //     center_scale_mode: todo!(),
        //     sides_scale_mode: todo!(),
        //     max_corner_scale: todo!(),
        // };
    }

    // Atlas: size columns rows [p(padding)] [o(offset)]
    #[test_case(
        "(32, 32) 4 8 p(1, 2) o(3, 4)",
        Some(Atlas { size: UVec2::new(32, 32), columns: 4, rows: 8,
                     padding: Some(UVec2::new(1, 2)), offset: Some(UVec2::new(3, 4)) });
        "size columns rows padding offset"
    )]
    #[test_case(
        "(32, 32) 4 8 p(1, 2)",
        Some(Atlas { size: UVec2::new(32, 32), columns: 4, rows: 8,
                     padding: Some(UVec2::new(1, 2)), offset: None });
        "size columns rows padding only"
    )]
    #[test_case(
        "(32, 32) 4 8 o(3, 4)",
        Some(Atlas { size: UVec2::new(32, 32), columns: 4, rows: 8,
                     padding: None, offset: Some(UVec2::new(3, 4)) });
        "size columns rows offset only"
    )]
    #[test_case(
        "(32, 32) 4 8",
        Some(Atlas { size: UVec2::new(32, 32), columns: 4, rows: 8,
                     padding: None, offset: None });
        "size columns rows only"
    )]
    #[test_case(
        "16 10 5",
        Some(Atlas { size: UVec2::new(16, 16), columns: 10, rows: 5,
                     padding: None, offset: None });
        "scalar size no optional fields"
    )]
    fn test_parse_atlas(input: &str, expected: Option<Atlas>) {
        match parse_atlas::<VerboseHtmlError>(input.as_bytes()) {
            Ok((rem, atlas)) => {
                assert_eq!(expected, atlas);
                assert_eq!(
                    rem.len(),
                    0,
                    "unexpected trailing input: {:?}",
                    std::str::from_utf8(rem)
                );
            }
            Err(err) => {
                panic!("parse_atlas failed for {:?}: {}", input, err);
            }
        }
    }
}
