//! Minimal HTML5 DOM backed by `html5ever` and `ego-tree`.
//!
//! Replaces `scraper` so `postden-html` doesn't compile CSS selector machinery (`selectors`,
//! `cssparser`, `cssparser-macros`) that it never uses.

use std::borrow::Cow;
use std::cell::{Ref, RefCell};

use ego_tree::{NodeId, Tree};
use html5ever::tendril::{StrTendril, TendrilSink as _};
use html5ever::tree_builder::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::{Attribute, ParseOpts, QualName, driver, local_name, ns};

#[derive(Debug)]
pub(crate) struct Html {
    pub(crate) tree: Tree<Node>,
}

impl Html {
    pub(crate) fn parse_document(document: &str) -> Self {
        let sink = Sink {
            state: RefCell::new(SinkState {
                tree: Tree::new(Node::Document),
                fallback: QualName::new(None, ns!(), local_name!("")),
            }),
        };
        driver::parse_document(sink, ParseOpts::default()).one(document)
    }
}

#[derive(Debug)]
pub(crate) enum Node {
    Document,
    Fragment,
    Doctype,
    Comment,
    Text(String),
    Element(Element),
    ProcessingInstruction,
}

impl Node {
    pub(crate) const fn as_element(&self) -> Option<&Element> {
        match self {
            Self::Element(e) => Some(e),
            _ => None,
        }
    }

    pub(crate) const fn as_text(&self) -> Option<&str> {
        match self {
            Self::Text(t) => Some(t.as_str()),
            _ => None,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Element {
    name: QualName,
    attrs: Vec<(String, String)>,
}

impl Element {
    fn new(name: QualName, raw_attrs: Vec<Attribute>) -> Self {
        let mut attrs: Vec<(String, String)> = Vec::with_capacity(raw_attrs.len());
        for attr in raw_attrs {
            let key: &str = &attr.name.local;
            if !attrs.iter().any(|(k, _)| k == key) {
                attrs.push((key.to_owned(), attr.value.to_string()));
            }
        }
        Self { name, attrs }
    }

    pub(crate) fn name(&self) -> &str {
        &self.name.local
    }

    pub(crate) fn attr(&self, name: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub(crate) fn attrs(&self) -> impl Iterator<Item = (&str, &str)> {
        self.attrs.iter().map(|(k, v)| (k.as_str(), v.as_str()))
    }
}

struct SinkState {
    tree: Tree<Node>,
    fallback: QualName,
}

struct Sink {
    state: RefCell<SinkState>,
}

impl TreeSink for Sink {
    type Handle = NodeId;
    type Output = Html;
    type ElemName<'a> = Ref<'a, QualName>;

    fn finish(self) -> Self::Output {
        Html {
            tree: self.state.into_inner().tree,
        }
    }

    fn parse_error(&self, _msg: Cow<'static, str>) {}

    fn get_document(&self) -> Self::Handle {
        self.state.borrow().tree.root().id()
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> Self::ElemName<'a> {
        Ref::map(self.state.borrow(), |state| {
            state
                .tree
                .get(*target)
                .and_then(|n| n.value().as_element())
                .map_or(&state.fallback, |e| &e.name)
        })
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        _flags: ElementFlags,
    ) -> Self::Handle {
        let is_template = name.ns == ns!(html) && name.local == local_name!("template");
        let mut state = self.state.borrow_mut();
        let mut node = state.tree.orphan(Node::Element(Element::new(name, attrs)));
        if is_template {
            node.append(Node::Fragment);
        }
        node.id()
    }

    fn create_comment(&self, _text: StrTendril) -> Self::Handle {
        self.state.borrow_mut().tree.orphan(Node::Comment).id()
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> Self::Handle {
        self.state
            .borrow_mut()
            .tree
            .orphan(Node::ProcessingInstruction)
            .id()
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        let mut state = self.state.borrow_mut();
        let Some(mut parent_node) = state.tree.get_mut(*parent) else {
            return;
        };
        match child {
            NodeOrText::AppendNode(id) => {
                parent_node.append_id(id);
            }
            NodeOrText::AppendText(text) => {
                let merged = parent_node
                    .last_child()
                    .is_some_and(|mut last| match last.value() {
                        Node::Text(existing) => {
                            existing.push_str(&text);
                            true
                        }
                        _ => false,
                    });
                if !merged {
                    parent_node.append(Node::Text(text.to_string()));
                }
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        let has_parent = self
            .state
            .borrow()
            .tree
            .get(*element)
            .is_some_and(|n| n.parent().is_some());
        if has_parent {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
        self.state
            .borrow_mut()
            .tree
            .root_mut()
            .append(Node::Doctype);
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        self.state
            .borrow()
            .tree
            .get(*target)
            .and_then(|n| n.first_child())
            .map_or(*target, |n| n.id())
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        x == y
    }

    fn set_quirks_mode(&self, _mode: QuirksMode) {}

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        let mut state = self.state.borrow_mut();
        if let NodeOrText::AppendNode(id) = new_node
            && let Some(mut node) = state.tree.get_mut(id)
        {
            node.detach();
        }
        let Some(mut sibling_node) = state.tree.get_mut(*sibling) else {
            return;
        };
        if sibling_node.parent().is_none() {
            return;
        }
        match new_node {
            NodeOrText::AppendNode(id) => {
                sibling_node.insert_id_before(id);
            }
            NodeOrText::AppendText(text) => {
                let merged =
                    sibling_node
                        .prev_sibling()
                        .is_some_and(|mut prev| match prev.value() {
                            Node::Text(existing) => {
                                existing.push_str(&text);
                                true
                            }
                            _ => false,
                        });
                if !merged {
                    sibling_node.insert_before(Node::Text(text.to_string()));
                }
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        let mut state = self.state.borrow_mut();
        let Some(mut node) = state.tree.get_mut(*target) else {
            return;
        };
        let Node::Element(element) = node.value() else {
            return;
        };
        for attr in attrs {
            let key: &str = &attr.name.local;
            if !element.attrs.iter().any(|(k, _)| k == key) {
                element.attrs.push((key.to_owned(), attr.value.to_string()));
            }
        }
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        if let Some(mut node) = self.state.borrow_mut().tree.get_mut(*target) {
            node.detach();
        }
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        if let Some(mut target) = self.state.borrow_mut().tree.get_mut(*new_parent) {
            target.reparent_from_id_append(*node);
        }
    }
}
