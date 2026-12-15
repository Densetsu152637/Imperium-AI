use super::*;

/// One routing scenario: the table, the settings, the request and the local runtime.
struct Case {
    name: &'static str,
    rows: Vec<CatalogModel>,
    routing: RoutingSettings,
    tags: Vec<String>,
    named: Option<&'static str>,
    tier: Tier,
    floor: Tier,
    location: Option<Location>,
    needs_tools: bool,
    deadline_s: Option<u32>,
    local: Option<ScoredLocal>,
    session: Option<&'static str>,
}

impl Case {
    fn new(name: &'static str, rows: Vec<CatalogModel>) -> Self {
        Self {
            name,
            rows,
            routing: RoutingSettings::default(),
            tags: Vec::new(),
            named: None,
            tier: Tier::default(),
            floor: Tier::default(),
            location: None,
            needs_tools: false,
            deadline_s: None,
            local: None,
            session: None,
        }
    }

    fn tags(self, tags: &[&str]) -> Self {
        Self {
            tags: tags.iter().map(|tag| tag.to_string()).collect(),
            ..self
        }
    }

    /// The outcome as one line: model id, whether it fell back, and the notes.
    fn outcome(&self) -> String {
        let request = TaskRequest {
            named: self.named,
            tier: self.tier,
            location: self.location,
            tags: &self.tags,
            session: self.session,
            needs_tools: self.needs_tools,
            deadline_s: self.deadline_s,
        };
        let local = self.local.as_ref().map(|l| l as &dyn LocalModels);
        let routed = route_noted_floor(
            &self.rows,
            &self.routing,
            &fallback(),
            request,
            self.floor.max(self.tier),
            local,
        );
        format!(
            "{}: {} fell_back={} notes=[{}]",
            self.name,
            routed.model.model,
            routed.fell_back,
            routed.notes.join(" | ")
        )
    }
}

fn user_rule(rule: RoutingRule) -> RoutingSettings {
    RoutingSettings {
        rules: vec![rule],
        ..RoutingSettings::default()
    }
}

fn characterisation_cases() -> Vec<Case> {
    let lane_local = || {
        ScoredLocal(vec![
            ("small", Availability::Fits, 0, 0, None),
            ("large", Availability::Loaded, 0, 300, Some(10.0)),
        ])
    };
    let mut emperor_rows = catalog();
    tagged(&mut emperor_rows, "big", &["emperor"]);
    let mut unpaid_rows = local_catalog();
    unpaid_rows
        .iter_mut()
        .find(|c| c.id == "mid")
        .unwrap()
        .model
        .pricing = None;
    let mut vision_rows = catalog();
    tagged(&mut vision_rows, "mid", &["vision"]);
    let mut no_tools_rows = catalog();
    tagged(&mut no_tools_rows, "cheap", &["no-tools"]);
    let mut windowed = catalog();
    windowed[1].model.context_window = Some(1000);
    let mut cases = vec![
        Case::new("plain", catalog()),
        Case::new("strong", catalog()),
        Case::new("cloud-preferred", catalog()),
        Case::new("named", catalog()),
        Case::new("named-local-without-runtime", local_catalog()),
        Case::new("local-strong", catalog()),
        Case::new("floor-above-request-tier", catalog()),
        Case::new("rule-use-models", catalog()),
        Case::new("rule-tier-and-location", catalog()),
        Case::new("builtin-menial", class_catalog()).tags(&["tests"]),
        Case::new("builtin-hard", class_catalog()).tags(&["math"]),
        Case::new("builtin-off", class_catalog()).tags(&["math"]),
        Case::new("lane-idle", lane_catalog()).tags(&["critique"]),
        Case::new("lane-backed-up", lane_catalog()).tags(&["critique"]),
        Case::new("knowledge-emperor", emperor_rows.clone()).tags(&["knowledge"]),
        Case::new("knowledge-missing-model", catalog()).tags(&["knowledge"]),
        Case::new("knowledge-model-too-low", emperor_rows.clone()).tags(&["knowledge"]),
        Case::new("vision", vision_rows.clone()).tags(&["vision"]),
        Case::new("no-tools", no_tools_rows),
        Case::new("long-context", windowed).tags(&["long-context"]),
        Case::new("queue-skip", local_catalog()),
        Case::new("location-all-backed-up", local_catalog()),
        Case::new("location-deadline-unmeetable", local_catalog()),
        Case::new("deadline-moves-to-hosted", local_catalog()),
        Case::new("cost-score-tie", local_catalog()),
        Case::new("deadline-hosted-unpaid", unpaid_rows),
        Case::new("knowledge-model-usable", catalog()).tags(&["knowledge"]),
        Case::new("knowledge-user-rule", emperor_rows.clone()).tags(&["knowledge"]),
        Case::new("knowledge-builtin-off", emperor_rows).tags(&["knowledge"]),
        Case::new("cpu-lane-rule-without-tag", lane_catalog()),
        Case::new("rule-requires-vision", vision_rows),
        Case::new("named-with-deadline", local_catalog()),
        Case::new("session-request", local_catalog()),
        Case::new("cheapest-availability-tie", local_catalog()),
    ];
    let by = |cases: &mut [Case], name: &str| -> usize {
        cases.iter().position(|c| c.name == name).unwrap()
    };
    let i = by(&mut cases, "plain");
    cases[i].tier = Tier::Basic;
    let i = by(&mut cases, "strong");
    cases[i].tier = Tier::Strong;
    let i = by(&mut cases, "cloud-preferred");
    cases[i].tier = Tier::Basic;
    cases[i].routing.prefer = Preference::Cloud;
    let i = by(&mut cases, "named");
    cases[i].named = Some("big");
    let i = by(&mut cases, "named-local-without-runtime");
    cases[i].named = Some("small");
    let i = by(&mut cases, "local-strong");
    cases[i].tier = Tier::Strong;
    cases[i].location = Some(Location::Local);
    let i = by(&mut cases, "floor-above-request-tier");
    cases[i].tier = Tier::Basic;
    cases[i].floor = Tier::Strong;
    let i = by(&mut cases, "rule-use-models");
    cases[i].routing = user_rule(RoutingRule {
        use_models: vec!["mid".into()],
        ..RoutingRule::default()
    });
    let i = by(&mut cases, "rule-tier-and-location");
    cases[i].routing = user_rule(RoutingRule {
        tier: Some(Tier::Standard),
        location: Some(Location::Cloud),
        ..RoutingRule::default()
    });
    let i = by(&mut cases, "builtin-off");
    cases[i].routing.builtin_rules = false;
    let i = by(&mut cases, "lane-idle");
    cases[i].local = Some(ScoredLocal(vec![
        ("small", Availability::Fits, 0, 0, None),
        ("large", Availability::Loaded, 0, 0, None),
    ]));
    let i = by(&mut cases, "lane-backed-up");
    cases[i].routing.max_queue_wait_s = 100;
    cases[i].local = Some(lane_local());
    let i = by(&mut cases, "knowledge-missing-model");
    cases[i].routing.knowledge_model = "nowhere".into();
    let i = by(&mut cases, "knowledge-model-too-low");
    cases[i].routing.knowledge_model = "big".into();
    cases[i].tier = Tier::Frontier;
    let i = by(&mut cases, "no-tools");
    cases[i].needs_tools = true;
    let i = by(&mut cases, "long-context");
    cases[i].routing.long_context_tokens = 5000;
    let i = by(&mut cases, "queue-skip");
    cases[i].routing.max_queue_wait_s = 10;
    cases[i].local = Some(lane_local());
    let slow = || {
        ScoredLocal(vec![
            ("small", Availability::Fits, 0, 0, Some(1.0)),
            ("large", Availability::Loaded, 0, 0, Some(1.0)),
        ])
    };
    let i = by(&mut cases, "location-all-backed-up");
    cases[i].routing.max_queue_wait_s = 10;
    cases[i].location = Some(Location::Local);
    cases[i].deadline_s = Some(5);
    cases[i].local = Some(ScoredLocal(vec![
        ("small", Availability::Fits, 0, 20, Some(1000.0)),
        ("large", Availability::Loaded, 0, 300, Some(1000.0)),
    ]));
    let i = by(&mut cases, "location-deadline-unmeetable");
    cases[i].location = Some(Location::Local);
    cases[i].deadline_s = Some(5);
    cases[i].local = Some(slow());
    let i = by(&mut cases, "deadline-moves-to-hosted");
    cases[i].routing.prefer = Preference::Local;
    cases[i].deadline_s = Some(5);
    cases[i].local = Some(slow());
    let i = by(&mut cases, "cost-score-tie");
    cases[i].routing.cost_score = true;
    cases[i].local = Some(ScoredLocal(vec![
        ("small", Availability::Fits, 30, 0, None),
        ("large", Availability::Fits, 60, 0, None),
    ]));
    let i = by(&mut cases, "deadline-hosted-unpaid");
    cases[i].routing.prefer = Preference::Local;
    cases[i].deadline_s = Some(5);
    cases[i].local = Some(slow());
    let i = by(&mut cases, "knowledge-model-usable");
    cases[i].routing.knowledge_model = "mid".into();
    let i = by(&mut cases, "knowledge-user-rule");
    cases[i].routing = user_rule(RoutingRule {
        when_tag: Some("knowledge".into()),
        ..RoutingRule::default()
    });
    let i = by(&mut cases, "knowledge-builtin-off");
    cases[i].routing.builtin_rules = false;
    let i = by(&mut cases, "cpu-lane-rule-without-tag");
    cases[i].routing = user_rule(RoutingRule {
        cpu_lane: true,
        ..RoutingRule::default()
    });
    cases[i].local = Some(ScoredLocal(vec![
        ("small", Availability::Fits, 0, 0, None),
        ("large", Availability::Loaded, 0, 0, None),
    ]));
    let i = by(&mut cases, "rule-requires-vision");
    cases[i].routing = user_rule(RoutingRule {
        require: vec![Capability::Vision],
        ..RoutingRule::default()
    });
    let i = by(&mut cases, "named-with-deadline");
    cases[i].named = Some("large");
    cases[i].deadline_s = Some(5);
    cases[i].local = Some(slow());
    let i = by(&mut cases, "session-request");
    cases[i].session = Some("s");
    cases[i].routing.prefer = Preference::Local;
    cases[i].local = Some(lane_local());
    let i = by(&mut cases, "cheapest-availability-tie");
    cases[i].local = Some(ScoredLocal(vec![
        ("small", Availability::Fits, 0, 0, None),
        ("large", Availability::Loaded, 0, 0, None),
    ]));
    cases
}

/// Pins what the router answers across its branches (named model, knowledge preference,
/// rules, CPU lane, ranking, location and queue relaxation, deadline notes), so the router
/// can be restructured without changing a choice or a note.
#[test]
fn the_router_answers_the_same_across_its_branches() {
    let got: Vec<String> = characterisation_cases().iter().map(Case::outcome).collect();
    assert_eq!(got, CHARACTERISATION_GOLDEN, "{got:#?}");
}

const CHARACTERISATION_GOLDEN: &[&str] = &[
    "plain: local fell_back=false notes=[]",
    "strong: big fell_back=false notes=[]",
    "cloud-preferred: mid fell_back=false notes=[]",
    "named: big fell_back=false notes=[]",
    "named-local-without-runtime: mid fell_back=false notes=[]",
    "local-strong: session fell_back=true notes=[]",
    "floor-above-request-tier: big fell_back=false notes=[]",
    "rule-use-models: mid fell_back=false notes=[]",
    "rule-tier-and-location: mid fell_back=false notes=[]",
    "builtin-menial: local fell_back=false notes=[]",
    "builtin-hard: frontier fell_back=false notes=[]",
    "builtin-off: local fell_back=false notes=[]",
    "lane-idle: large fell_back=false notes=[critique tasks prefer the CPU lane: sent to large]",
    "lane-backed-up: small fell_back=false notes=[no CPU-lane row can take the critique task now, so it was routed by tier]",
    "knowledge-emperor: big fell_back=false notes=[knowledge agents prefer big: the task was sent to it]",
    "knowledge-missing-model: local fell_back=false notes=[routing.knowledge_model nowhere is not available (turned off, missing from the model folders, or not in the model table), so the knowledge task was routed normally]",
    "knowledge-model-too-low: session fell_back=true notes=[routing.knowledge_model big cannot take the knowledge task now (queue, tier or location), so it was routed normally]",
    "vision: mid fell_back=false notes=[routing skipped local (it reads no images (its row lacks the tag `vision`)); big (it reads no images (its row lacks the tag `vision`))]",
    "no-tools: local fell_back=false notes=[]",
    "long-context: session fell_back=true notes=[routing skipped mid (its context window of 1000 tokens is under 5000); local (its context window is unknown, and 5000 tokens are needed); big (its context window is unknown, and 5000 tokens are needed)]",
    "queue-skip: small fell_back=false notes=[routing skipped large (its expected queue wait of 300 s is over the 10 s limit (routing.max_queue_wait_s))]",
    "location-all-backed-up: large fell_back=false notes=[no model in the task's location could meet its 5 s deadline, so the deadline was not applied | every model in the task's location was backed up, so the queue limit was not applied]",
    "location-deadline-unmeetable: large fell_back=false notes=[no model in the task's location could meet its 5 s deadline, so the deadline was not applied]",
    "deadline-moves-to-hosted: mid fell_back=false notes=[routing skipped small (it would start after 0 s and run about 2000 s, past the task's 5 s deadline); large (it would start after 0 s and run about 2000 s, past the task's 5 s deadline) | the deadline moved this task to a paid hosted model: mid]",
    "cost-score-tie: small fell_back=false notes=[]",
    "deadline-hosted-unpaid: mid fell_back=false notes=[routing skipped small (it would start after 0 s and run about 2000 s, past the task's 5 s deadline); large (it would start after 0 s and run about 2000 s, past the task's 5 s deadline) | the deadline passed over local models; this task runs on hosted model mid]",
    "knowledge-model-usable: mid fell_back=false notes=[knowledge agents prefer mid: the task was sent to it]",
    "knowledge-user-rule: local fell_back=false notes=[]",
    "knowledge-builtin-off: local fell_back=false notes=[]",
    "cpu-lane-rule-without-tag: large fell_back=false notes=[this tasks prefer the CPU lane: sent to large]",
    "rule-requires-vision: mid fell_back=false notes=[routing skipped local (it reads no images (its row lacks the tag `vision`)); big (it reads no images (its row lacks the tag `vision`))]",
    "named-with-deadline: large fell_back=false notes=[routing skipped small (it would start after 0 s and run about 2000 s, past the task's 5 s deadline)]",
    "session-request: small fell_back=false notes=[routing skipped large (its expected queue wait of 300 s is over the 120 s limit (routing.max_queue_wait_s))]",
    "cheapest-availability-tie: large fell_back=false notes=[]",
];
