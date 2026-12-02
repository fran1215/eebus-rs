//! Parses the subset of XML Schema used by the SPINE XSDs into a small model.
//!
//! Anything outside that subset is rejected with an error instead of being guessed,
//! so a new XSD release that uses new constructs fails loudly.

use alloc::collections::BTreeMap;
use std::path::Path;

use anyhow::{Context as _, Result, bail, ensure};
use roxmltree::Node;

/// Reference to a type: an XSD built-in or a named SPINE type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum TypeRef {
    Builtin(Builtin),
    Named(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Builtin {
    Boolean,
    String,
    Date,
    DateTime,
    Duration,
    Time,
    HexBinary,
    Integer,
    Long,
    Int,
    Short,
    Byte,
    UnsignedLong,
    UnsignedInt,
    UnsignedShort,
    UnsignedByte,
    Double,
    Float,
}

impl Builtin {
    fn parse(name: &str) -> Result<Self> {
        Ok(match name {
            "boolean" => Self::Boolean,
            "string" => Self::String,
            "date" => Self::Date,
            "dateTime" => Self::DateTime,
            "duration" => Self::Duration,
            "time" => Self::Time,
            "hexBinary" => Self::HexBinary,
            "integer" => Self::Integer,
            "long" => Self::Long,
            "int" => Self::Int,
            "short" => Self::Short,
            "byte" => Self::Byte,
            "unsignedLong" => Self::UnsignedLong,
            "unsignedInt" => Self::UnsignedInt,
            "unsignedShort" => Self::UnsignedShort,
            "unsignedByte" => Self::UnsignedByte,
            "double" => Self::Double,
            "float" => Self::Float,
            other => bail!("unsupported built-in type xs:{other}"),
        })
    }
}

/// How often a particle may occur.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Occurs {
    /// Exactly once.
    Required,
    /// Zero or one time.
    Optional,
    /// Any number of times (`maxOccurs` > 1).
    List,
}

impl Occurs {
    fn parse(node: Node<'_, '_>) -> Result<Self> {
        let min = node.attribute("minOccurs").unwrap_or("1");
        let max = node.attribute("maxOccurs").unwrap_or("1");
        let repeated = match max {
            "unbounded" => true,
            max => max.parse::<u32>().context("invalid maxOccurs")? > 1,
        };
        Ok(match (repeated, min) {
            (true, _) => Self::List,
            (false, "0") => Self::Optional,
            (false, "1") => Self::Required,
            (false, min) => bail!("unsupported minOccurs={min}"),
        })
    }

    /// Occurrence of a particle with occurrence `inner` inside a sequence or group
    /// that itself occurs `self` times.
    pub(super) fn nest(self, inner: Self) -> Result<Self> {
        Ok(match (self, inner) {
            (Self::Required, inner) => inner,
            (Self::Optional, Self::List) => Self::List,
            (Self::Optional, _) => Self::Optional,
            (Self::List, _) => bail!("repeated sequences/groups are not supported"),
        })
    }
}

#[derive(Debug, Clone)]
pub(super) enum Particle {
    Element {
        name: String,
        ty: TypeRef,
        occurs: Occurs,
    },
    Group {
        name: String,
        occurs: Occurs,
    },
    Sequence {
        particles: Vec<Self>,
        occurs: Occurs,
    },
}

#[derive(Debug, Clone)]
pub(super) enum SimpleType {
    /// A restriction without enumerations (facets are not enforced), or a union of
    /// built-in types (represented as text).
    Alias(TypeRef),
    /// A closed list of string values.
    Enum(Vec<String>),
    /// Union of enumeration types. With `extensible` (`EnumExtendType` is a member),
    /// values outside the enumerations are allowed as well.
    EnumUnion {
        members: Vec<String>,
        extensible: bool,
    },
}

#[derive(Debug, Clone)]
pub(super) enum ComplexType {
    Empty,
    Sequence(Vec<Particle>),
    /// `simpleContent` extension or `complexContent` restriction: same JSON shape as
    /// the base type.
    Alias(TypeRef),
    Extension {
        base: String,
        particles: Vec<Particle>,
    },
}

#[derive(Debug, Clone)]
pub(super) enum Group {
    Sequence(Vec<Particle>),
    /// Names of the global elements to choose from.
    Choice(Vec<String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ItemKind {
    SimpleType,
    ComplexType,
    ChoiceGroup,
}

/// Items declared in one XSD file, in document order.
#[derive(Debug)]
pub(super) struct SchemaFile {
    pub(super) file_name: String,
    pub(super) items: Vec<(ItemKind, String)>,
}

#[derive(Debug, Default)]
pub(super) struct Schema {
    pub(super) version: String,
    pub(super) files: Vec<SchemaFile>,
    pub(super) simple_types: BTreeMap<String, SimpleType>,
    pub(super) complex_types: BTreeMap<String, ComplexType>,
    pub(super) elements: BTreeMap<String, TypeRef>,
    pub(super) groups: BTreeMap<String, Group>,
}

fn children<'a, 'i>(node: Node<'a, 'i>) -> impl Iterator<Item = Node<'a, 'i>> {
    node.children()
        .filter(|n| n.is_element() && n.tag_name().name() != "annotation")
}

fn only_child<'a, 'i>(node: Node<'a, 'i>) -> Result<Node<'a, 'i>> {
    let mut kids = children(node);
    match (kids.next(), kids.next()) {
        (Some(kid), None) => Ok(kid),
        _ => bail!(
            "expected exactly one child in xs:{}",
            node.tag_name().name()
        ),
    }
}

fn attr<'a>(node: Node<'a, '_>, name: &str) -> Result<&'a str> {
    node.attribute(name)
        .with_context(|| format!("xs:{} without `{name}`", node.tag_name().name()))
}

/// Strips a namespace prefix (`ns_p:FooType` → `FooType`).
fn local(qname: &str) -> &str {
    qname.rsplit_once(':').map_or(qname, |(_, name)| name)
}

fn type_ref(qname: &str) -> Result<TypeRef> {
    match qname.split_once(':') {
        Some(("xs", builtin)) => Ok(TypeRef::Builtin(Builtin::parse(builtin)?)),
        _ => Ok(TypeRef::Named(local(qname).to_owned())),
    }
}

/// Type of an element declaration: its `type` attribute or an anonymous restriction.
fn element_type(node: Node<'_, '_>) -> Result<TypeRef> {
    if let Some(ty) = node.attribute("type") {
        return type_ref(ty);
    }
    let anonymous = only_child(node)?;
    match anonymous.tag_name().name() {
        // Anonymous `complexContent` restriction: same JSON shape as the base type.
        "complexType" => {
            let content = only_child(anonymous)?;
            let restriction = only_child(content)?;
            ensure!(
                content.tag_name().name() == "complexContent"
                    && restriction.tag_name().name() == "restriction",
                "unsupported anonymous complex type"
            );
            Ok(TypeRef::Named(local(attr(restriction, "base")?).to_owned()))
        }
        // Anonymous simple restriction: facets are not enforced.
        "simpleType" => {
            let restriction = only_child(anonymous)?;
            ensure!(
                restriction.tag_name().name() == "restriction"
                    && !children(restriction).any(|n| n.tag_name().name() == "enumeration"),
                "unsupported anonymous simple type"
            );
            type_ref(attr(restriction, "base")?)
        }
        other => bail!("unsupported anonymous xs:{other}"),
    }
}

impl Schema {
    /// Loads every `*.xsd` file of a directory.
    pub(super) fn load(dir: &Path) -> Result<Self> {
        let mut paths = std::fs::read_dir(dir)
            .with_context(|| format!("reading {}", dir.display()))?
            .map(|entry| entry.map(|e| e.path()))
            .collect::<std::io::Result<Vec<_>>>()?;
        paths.retain(|p| p.extension().is_some_and(|ext| ext == "xsd"));
        paths.sort();
        ensure!(!paths.is_empty(), "no .xsd files in {}", dir.display());

        let texts = paths
            .iter()
            .map(|p| std::fs::read_to_string(p).with_context(|| format!("reading {}", p.display())))
            .collect::<Result<Vec<_>>>()?;
        let docs = texts
            .iter()
            .zip(&paths)
            .map(|(text, p)| {
                roxmltree::Document::parse(text).with_context(|| format!("parsing {}", p.display()))
            })
            .collect::<Result<Vec<_>>>()?;

        let mut schema = Self::default();

        // Pass 1: global elements, so that `ref`s can be resolved in any order.
        for doc in &docs {
            for node in children(doc.root_element()) {
                if node.tag_name().name() == "element" {
                    let name = attr(node, "name")?;
                    let ty = element_type(node).with_context(|| format!("element {name}"))?;
                    ensure!(
                        schema.elements.insert(name.to_owned(), ty).is_none(),
                        "duplicate element {name}"
                    );
                }
            }
        }

        // Pass 2: types and groups.
        for (doc, path) in docs.iter().zip(&paths) {
            let file_name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .into_owned();
            schema
                .load_file(doc.root_element(), file_name)
                .with_context(|| format!("in {}", path.display()))?;
        }
        Ok(schema)
    }

    fn load_file(&mut self, root: Node<'_, '_>, file_name: String) -> Result<()> {
        if let Some(version) = root.attribute("version") {
            ensure!(
                self.version.is_empty() || self.version == version,
                "mixed schema versions {} and {version}",
                self.version
            );
            version.clone_into(&mut self.version);
        }

        let mut items = Vec::new();
        for node in children(root) {
            let kind = node.tag_name().name();
            if matches!(kind, "element" | "include") {
                continue;
            }
            let name = attr(node, "name")?.to_owned();
            let context = || format!("xs:{kind} {name}");
            let item = match kind {
                "simpleType" => {
                    let ty = Self::parse_simple_type(node).with_context(context)?;
                    ensure!(
                        self.simple_types.insert(name.clone(), ty).is_none(),
                        "duplicate {name}"
                    );
                    Some(ItemKind::SimpleType)
                }
                "complexType" => {
                    let ty = self.parse_complex_type(node).with_context(context)?;
                    ensure!(
                        self.complex_types.insert(name.clone(), ty).is_none(),
                        "duplicate {name}"
                    );
                    Some(ItemKind::ComplexType)
                }
                "group" => {
                    let group = self.parse_group(node).with_context(context)?;
                    let kind = matches!(group, Group::Choice(_)).then_some(ItemKind::ChoiceGroup);
                    ensure!(
                        self.groups.insert(name.clone(), group).is_none(),
                        "duplicate {name}"
                    );
                    kind
                }
                other => bail!("unsupported top-level xs:{other}"),
            };
            if let Some(item) = item {
                items.push((item, name));
            }
        }
        self.files.push(SchemaFile { file_name, items });
        Ok(())
    }

    fn parse_simple_type(node: Node<'_, '_>) -> Result<SimpleType> {
        let content = only_child(node)?;
        match content.tag_name().name() {
            "restriction" => {
                let values: Vec<String> = children(content)
                    .filter(|n| n.tag_name().name() == "enumeration")
                    .map(|n| attr(n, "value").map(str::to_owned))
                    .collect::<Result<_>>()?;
                if values.is_empty() {
                    type_ref(attr(content, "base")?).map(SimpleType::Alias)
                } else {
                    Ok(SimpleType::Enum(values))
                }
            }
            "union" => {
                let members: Vec<&str> = attr(content, "memberTypes")?.split_whitespace().collect();
                if members.iter().all(|m| m.starts_with("xs:")) {
                    // E.g. `xs:duration xs:dateTime`: kept as text.
                    Ok(SimpleType::Alias(TypeRef::Builtin(Builtin::String)))
                } else if members.iter().any(|m| m.starts_with("xs:")) {
                    bail!("unsupported union {members:?}")
                } else {
                    // Members are checked to be enumerations when generating code.
                    let extensible = members.iter().any(|m| local(m) == "EnumExtendType");
                    Ok(SimpleType::EnumUnion {
                        members: members
                            .iter()
                            .map(|m| local(m))
                            .filter(|m| *m != "EnumExtendType")
                            .map(str::to_owned)
                            .collect(),
                        extensible,
                    })
                }
            }
            other => bail!("unsupported xs:{other}"),
        }
    }

    fn parse_complex_type(&self, node: Node<'_, '_>) -> Result<ComplexType> {
        let kids: Vec<_> = children(node).collect();
        let [content] = kids.as_slice() else {
            ensure!(kids.is_empty(), "unsupported complex type content");
            return Ok(ComplexType::Empty);
        };
        match content.tag_name().name() {
            "sequence" => self.parse_particles(*content).map(ComplexType::Sequence),
            "simpleContent" => {
                let derivation = only_child(*content)?;
                type_ref(attr(derivation, "base")?).map(ComplexType::Alias)
            }
            "complexContent" => {
                let derivation = only_child(*content)?;
                let base = local(attr(derivation, "base")?).to_owned();
                match derivation.tag_name().name() {
                    "restriction" => Ok(ComplexType::Alias(TypeRef::Named(base))),
                    "extension" => {
                        let particles = match children(derivation).next() {
                            Some(seq) if seq.tag_name().name() == "sequence" => {
                                self.parse_particles(seq)?
                            }
                            None => Vec::new(),
                            Some(other) => bail!("unsupported xs:{}", other.tag_name().name()),
                        };
                        Ok(ComplexType::Extension { base, particles })
                    }
                    other => bail!("unsupported xs:{other}"),
                }
            }
            other => bail!("unsupported xs:{other}"),
        }
    }

    fn parse_particles(&self, sequence: Node<'_, '_>) -> Result<Vec<Particle>> {
        children(sequence)
            .map(|node| {
                let occurs = Occurs::parse(node)?;
                Ok(match node.tag_name().name() {
                    "element" => {
                        let (name, ty) = if let Some(reference) = node.attribute("ref") {
                            let name = local(reference);
                            let ty = self
                                .elements
                                .get(name)
                                .with_context(|| format!("unknown element {name}"))?;
                            (name.to_owned(), ty.clone())
                        } else {
                            let name = attr(node, "name")?;
                            let ty =
                                element_type(node).with_context(|| format!("element {name}"))?;
                            (name.to_owned(), ty)
                        };
                        Particle::Element { name, ty, occurs }
                    }
                    "group" => Particle::Group {
                        name: local(attr(node, "ref")?).to_owned(),
                        occurs,
                    },
                    "sequence" => Particle::Sequence {
                        particles: self.parse_particles(node)?,
                        occurs,
                    },
                    other => bail!("unsupported xs:{other} in a sequence"),
                })
            })
            .collect()
    }

    fn parse_group(&self, node: Node<'_, '_>) -> Result<Group> {
        let content = only_child(node)?;
        match content.tag_name().name() {
            "sequence" => self.parse_particles(content).map(Group::Sequence),
            "choice" => children(content)
                .map(|alternative| {
                    ensure!(
                        alternative.tag_name().name() == "element"
                            && Occurs::parse(alternative)? == Occurs::Required,
                        "choice alternatives must be plain element references"
                    );
                    let name = local(attr(alternative, "ref")?);
                    ensure!(self.elements.contains_key(name), "unknown element {name}");
                    Ok(name.to_owned())
                })
                .collect::<Result<_>>()
                .map(Group::Choice),
            other => bail!("unsupported xs:{other}"),
        }
    }
}
