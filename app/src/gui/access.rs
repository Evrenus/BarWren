//! What a screen reader sees: a list of jobs, each with its progress and a button.

use accesskit::{
    Action, ActionHandler, ActionRequest, ActivationHandler, Live, Node, NodeId, Rect, Role,
    TreeId, TreeInfo, TreeUpdate,
};
use barwren_app::face::Face;

use super::{main_thread, panel};

const ROOT: NodeId = NodeId(0);
const LIST: NodeId = NodeId(1);
const NEWS: NodeId = NodeId(2);
const FIRST: u64 = 16;

/// A card in the tree. `number` belongs to it as long as it is on the panel.
pub struct Item<'a> {
    pub number: u64,
    pub face: &'a Face,
    /// From 0 to 1, or `None` when unknown.
    pub progress: Option<f64>,
    /// In physical pixels of the window.
    pub area: [f32; 4],
    pub button: [f32; 4],
}

fn card_id(number: u64) -> NodeId {
    NodeId(FIRST + number * 4)
}

fn button_id(number: u64) -> NodeId {
    NodeId(FIRST + number * 4 + 1)
}

fn bar_id(number: u64) -> NodeId {
    NodeId(FIRST + number * 4 + 2)
}

/// The card whose button has this id.
pub fn button_number(id: NodeId) -> Option<u64> {
    let rest = id.0.checked_sub(FIRST)?;
    (rest % 4 == 1).then_some(rest / 4)
}

fn rect([left, top, right, bottom]: [f32; 4]) -> Rect {
    Rect::new(left.into(), top.into(), right.into(), bottom.into())
}

/// The large and the small texts of a card in one sentence.
fn words(face: &Face) -> String {
    let value = format!("{}{}", face.value.main, face.value.unit);
    [
        &value,
        &face.status,
        &face.step,
        &face.message,
        &face.origin,
    ]
    .into_iter()
    .filter(|text| !text.is_empty())
    .cloned()
    .collect::<Vec<_>>()
    .join(", ")
}

pub fn tree(items: &[Item], focus: Option<u64>, news: &str) -> TreeUpdate {
    let mut root = Node::new(Role::Window);
    root.set_label("BarWren");
    root.set_children(vec![LIST, NEWS]);
    let mut list = Node::new(Role::List);
    list.set_label("Jobs");
    list.set_children(items.iter().map(|i| card_id(i.number)).collect::<Vec<_>>());
    let mut live = Node::new(Role::Label);
    live.set_live(Live::Polite);
    live.set_value(news);
    let mut nodes = vec![(ROOT, root), (LIST, list), (NEWS, live)];
    for item in items {
        let mut card = Node::new(Role::ListItem);
        card.set_label(format!("{}, {}", item.face.title, words(item.face)));
        card.set_bounds(rect(item.area));
        card.set_children(vec![bar_id(item.number), button_id(item.number)]);
        let mut bar = Node::new(Role::ProgressIndicator);
        bar.set_label(&*item.face.title);
        bar.set_bounds(rect(item.area));
        match item.progress {
            Some(progress) => {
                bar.set_min_numeric_value(0.0);
                bar.set_max_numeric_value(100.0);
                // Rounded down like the text, so that 100 appears only when it is true.
                bar.set_numeric_value((progress * 100.0).clamp(0.0, 100.0).floor());
            }
            None => bar.set_value("unknown"),
        }
        let mut button = Node::new(Role::Button);
        button.set_label(format!("Hide {}", item.face.title));
        button.set_description("Hides this card. The job keeps running.");
        button.set_bounds(rect(item.button));
        button.add_action(Action::Click);
        button.add_action(Action::Focus);
        nodes.extend([
            (card_id(item.number), card),
            (bar_id(item.number), bar),
            (button_id(item.number), button),
        ]);
    }
    TreeUpdate {
        nodes,
        tree: Some(TreeInfo::new(ROOT)),
        tree_id: TreeId::ROOT,
        focus: focus.map_or(ROOT, button_id),
    }
}

pub struct Activation;

impl ActivationHandler for Activation {
    fn request_initial_tree(&mut self) -> Option<TreeUpdate> {
        panel::access_tree()
    }
}

pub struct Actions;

impl ActionHandler for Actions {
    fn do_action(&mut self, request: ActionRequest) {
        main_thread::run(move || panel::on_access_action(&request));
    }
}
