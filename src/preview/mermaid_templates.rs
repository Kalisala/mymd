//! Built-in starter example and all 25 Mermaid diagram templates supported by
//! `mermaid-svg`, plus helpers for embedding/updating `%%{init: ...}%%` style
//! directives in Mermaid source documents.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MermaidTemplateCategory {
    FlowBehavior,
    ArchitectureData,
    PlanningHierarchy,
    ChartsMetrics,
}

impl MermaidTemplateCategory {
    pub const ALL: &'static [Self] = &[
        Self::FlowBehavior,
        Self::ArchitectureData,
        Self::PlanningHierarchy,
        Self::ChartsMetrics,
    ];

    pub fn label_key(self) -> &'static str {
        match self {
            Self::FlowBehavior => "mermaid.cat_flow",
            Self::ArchitectureData => "mermaid.cat_arch",
            Self::PlanningHierarchy => "mermaid.cat_plan",
            Self::ChartsMetrics => "mermaid.cat_charts",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct MermaidTemplate {
    pub id: &'static str,
    pub name: &'static str,
    pub category: MermaidTemplateCategory,
    pub source: &'static str,
}

impl MermaidTemplate {
    /// Concise diagram declaration line (e.g. `flowchart TD`, `sequenceDiagram`), skipping
    /// any leading YAML frontmatter (`--- ... ---`) or Mermaid comments (`%%`).
    pub fn syntax_hint(&self) -> &'static str {
        let mut in_frontmatter = false;
        let mut saw_first = false;
        for raw in self.source.lines() {
            let trimmed = raw.trim();
            if !saw_first && trimmed == "---" {
                saw_first = true;
                in_frontmatter = true;
                continue;
            }
            saw_first = true;
            if in_frontmatter {
                if trimmed == "---" {
                    in_frontmatter = false;
                }
                continue;
            }
            if trimmed.is_empty() || trimmed.starts_with("%%") {
                continue;
            }
            return trimmed;
        }
        self.id
    }
}

/// Initial example loaded when creating a new Mermaid diagram document,
/// demonstrating basic shapes, labeled decisions, subgraphs, and custom styling.
pub const INITIAL_MERMAID_EXAMPLE: &str = r#"%% Welcome to MyMD Mermaid Editor!
%% Tip: Pick any of the 25 diagram types from "Templates" above,
%% or switch built-in themes (default, dark, forest, neutral, base) & custom styling.
flowchart TD
    Start([Choose Diagram Type]) --> Goal{What do you need?}
    Goal -->|Process / Logic| Flow[Flowchart / State]
    Goal -->|Interactions| Seq[Sequence / ZenUML]
    Goal -->|Data & Systems| Arch[Class / ER / C4 / Architecture]
    Goal -->|Metrics & Plans| Plan[Pie / Mindmap / GitGraph / Gantt]

    subgraph Style["Styling & Export"]
        Theme[Pick Theme or Custom Style] --> Export[Export Crisp SVG]
    end

    Flow --> Theme
    Seq --> Theme
    Arch --> Theme
    Plan --> Theme

    classDef accent fill:#e0f2fe,stroke:#0284c7,stroke-width:2px,color:#0c4a6e
    class Start,Export accent
"#;

/// All 25 Mermaid diagram templates supported by `mermaid-svg`.
pub const MERMAID_TEMPLATES: &[MermaidTemplate] = &[
    // --- Flow & Behavior ---
    MermaidTemplate {
        id: "flowchart",
        name: "Flowchart",
        category: MermaidTemplateCategory::FlowBehavior,
        source: r#"flowchart TD
    A[Submit Request] --> B[Manager Review]
    B --> C{Approved?}
    C -->|No| D[Modify Details]
    D --> A
    C -->|Yes| E[Execute Request]
    E --> F([Archive Record])
"#,
    },
    MermaidTemplate {
        id: "sequence",
        name: "Sequence",
        category: MermaidTemplateCategory::FlowBehavior,
        source: r#"sequenceDiagram
    actor User
    participant App
    participant API
    participant DB

    User->>App: Submit form
    App->>API: POST /orders
    activate API
    API->>DB: INSERT order
    DB-->>API: order_id
    API-->>App: 201 Created
    deactivate API
    App-->>User: Show confirmation
"#,
    },
    MermaidTemplate {
        id: "state",
        name: "State",
        category: MermaidTemplateCategory::FlowBehavior,
        source: r#"stateDiagram-v2
    [*] --> Pending
    Pending --> Processing: Start payment
    Processing --> Paid: Success
    Processing --> Failed: Declined
    Failed --> Pending: Retry
    Pending --> Cancelled: Cancel
    Paid --> Shipped: Dispatch
    Shipped --> Completed: Delivered
    Completed --> [*]
    Cancelled --> [*]
"#,
    },
    MermaidTemplate {
        id: "zenuml",
        name: "ZenUML",
        category: MermaidTemplateCategory::FlowBehavior,
        source: r#"zenuml
    title Order Checkout
    @Actor Customer
    @Boundary WebApp
    @Control OrderService
    Customer->WebApp.checkout() {
        WebApp->OrderService.createOrder() {
            return orderId
        }
    }
"#,
    },
    MermaidTemplate {
        id: "journey",
        name: "User Journey",
        category: MermaidTemplateCategory::FlowBehavior,
        source: r#"journey
    title Onboarding Experience
    section Discover
        Visit landing page: 5: Visitor
        Browse docs: 4: Visitor
    section Adopt
        Download app: 5: User
        Open first diagram: 5: User
        Export SVG: 4: User
"#,
    },
    // --- Architecture & Data ---
    MermaidTemplate {
        id: "class",
        name: "Class",
        category: MermaidTemplateCategory::ArchitectureData,
        source: r#"classDiagram
    class Document {
        +String title
        +String content
        +save() bool
        +isDirty() bool
    }
    class MarkdownDoc {
        +Vec~Heading~ headings
        +renderPreview()
    }
    class MermaidDoc {
        +String theme
        +exportSvg() String
    }
    Document <|-- MarkdownDoc
    Document <|-- MermaidDoc
"#,
    },
    MermaidTemplate {
        id: "er",
        name: "ER Diagram",
        category: MermaidTemplateCategory::ArchitectureData,
        source: r#"erDiagram
    CUSTOMER ||--o{ ORDER : places
    ORDER ||--|{ LINE_ITEM : contains
    PRODUCT ||--o{ LINE_ITEM : referenced_by
    CUSTOMER {
        int id PK
        string name
        string email
    }
    ORDER {
        int id PK
        date created_at
        string status
    }
"#,
    },
    MermaidTemplate {
        id: "c4",
        name: "C4 Context",
        category: MermaidTemplateCategory::ArchitectureData,
        source: r#"C4Context
    title System Context Diagram
    Person(user, "Writer", "Authors Markdown and diagrams")
    System(mymd, "MyMD", "Native pure-Rust desktop editor")
    System_Ext(git, "Git Repository", "Stores versioned documentation")
    Rel(user, mymd, "Edits & previews")
    Rel(mymd, git, "Reads & saves files")
"#,
    },
    MermaidTemplate {
        id: "architecture",
        name: "Architecture",
        category: MermaidTemplateCategory::ArchitectureData,
        source: r#"architecture-beta
    group cloud(cloud)[Cloud Platform]
    service api(server)[API Gateway] in cloud
    service worker(server)[Render Worker] in cloud
    service db(database)[PostgreSQL] in cloud
    service store(disk)[Object Storage] in cloud

    api:R -- L:worker
    worker:B -- T:db
    worker:R -- L:store
"#,
    },
    MermaidTemplate {
        id: "block",
        name: "Block",
        category: MermaidTemplateCategory::ArchitectureData,
        source: r#"block-beta
    columns 3
    Frontend["Editor UI"] space Preview["SVG Preview"]
    space:3
    Parser["Mermaid Parser"] Layout["Layout Engine"] Raster["resvg Rasterizer"]
    Frontend --> Parser
    Parser --> Layout
    Layout --> Raster
    Raster --> Preview
"#,
    },
    MermaidTemplate {
        id: "packet",
        name: "Packet",
        category: MermaidTemplateCategory::ArchitectureData,
        source: r#"packet-beta
    title TCP Header Layout
    0-15: "Source Port"
    16-31: "Destination Port"
    32-63: "Sequence Number"
    64-95: "Acknowledgment Number"
    96-99: "Offset"
    100-105: "Reserved"
    106-111: "Flags"
    112-127: "Window Size"
"#,
    },
    MermaidTemplate {
        id: "requirement",
        name: "Requirement",
        category: MermaidTemplateCategory::ArchitectureData,
        source: r#"requirementDiagram
    requirement offline_render {
        id: REQ-1
        text: Render diagrams completely offline
        risk: low
        verifymethod: test
    }
    element pure_rust_engine {
        type: component
        docref: src/preview/mermaid.rs
    }
    pure_rust_engine - satisfies -> offline_render
"#,
    },
    // --- Planning & Hierarchy ---
    MermaidTemplate {
        id: "mindmap",
        name: "Mindmap",
        category: MermaidTemplateCategory::PlanningHierarchy,
        source: r#"mindmap
  root((Software Delivery))
    Design
      Wireframes
      Architecture
      Accessibility
    Build
      Frontend
      Backend
      Storage
    Verify
      Unit Tests
      Benchmarks
      Security
    Release
      Packaging
      Changelog
      Monitoring
"#,
    },
    MermaidTemplate {
        id: "gitgraph",
        name: "GitGraph",
        category: MermaidTemplateCategory::PlanningHierarchy,
        source: r#"gitGraph
    commit id: "Initial Commit"
    branch develop
    checkout develop
    commit id: "Add Feature"
    commit id: "Write Tests"
    branch hotfix
    checkout hotfix
    commit id: "Fix Layout"
    checkout develop
    merge hotfix
    commit id: "Prepare Release"
    checkout main
    merge develop
    commit id: "Release v1.0" tag: "v1.0"
"#,
    },
    MermaidTemplate {
        id: "gantt",
        name: "Gantt",
        category: MermaidTemplateCategory::PlanningHierarchy,
        source: r#"gantt
    title Release Roadmap
    dateFormat YYYY-MM-DD
    section Planning
        Spec & Wireframes :done, p1, 2026-01-01, 5d
        Architecture      :done, p2, after p1, 4d
    section Implementation
        Core Engine       :active, i1, after p2, 10d
        UI Polish         :i2, after i1, 6d
    section Launch
        QA & Benchmarks   :q1, after i2, 5d
        v1.0 Release      :milestone, after q1, 0d
"#,
    },
    MermaidTemplate {
        id: "timeline",
        name: "Timeline",
        category: MermaidTemplateCategory::PlanningHierarchy,
        source: r#"timeline
    title Product Evolution
    2024 : Initial Markdown Viewer
         : Syntax Highlighting
    2025 : Split View & Scroll Sync
         : JSON / XML / CSV Tools
    2026 : Pure-Rust Mermaid Engine
         : 25 Diagram Templates & Themes
"#,
    },
    MermaidTemplate {
        id: "kanban",
        name: "Kanban",
        category: MermaidTemplateCategory::PlanningHierarchy,
        source: r#"kanban
    Backlog
        [Export PDF]@{ priority: 'Low' }
        [Custom Shortcuts]@{ assigned: 'Alex', priority: 'Medium' }
    In Progress
        [Mermaid Themes]@{ assigned: 'Sam', priority: 'High' }
        [Template Picker]@{ assigned: 'Sam', priority: 'High' }
    Done
        [Fast Startup]@{ assigned: 'Lee', priority: 'High' }
        [Async Preview]@{ assigned: 'Lee', priority: 'High' }
"#,
    },
    MermaidTemplate {
        id: "ishikawa",
        name: "Ishikawa (Fishbone)",
        category: MermaidTemplateCategory::PlanningHierarchy,
        source: r#"ishikawa-beta
    Blurry Photo
        Process
            Out of focus
            Shutter speed too slow
            Protective film not removed
            Beautification filter applied
        User
            Shaky hands
        Equipment
            LENS
                Inappropriate lens
                Damaged lens
                Dirty lens
            SENSOR
                Damaged sensor
                Dirty sensor
        Environment
            Subject moved too quickly
            Too dark
"#,
    },
    MermaidTemplate {
        id: "treeview",
        name: "TreeView",
        category: MermaidTemplateCategory::PlanningHierarchy,
        source: r#"---
config:
  treeView:
    showIcons: true
---
treeView-beta
my-project/
  src/
    components/
      Navbar.tsx ## Global navigation bar
      Footer.tsx
    App.tsx :::highlight icon(logos:react) ## Main application component
    index.ts ## Entry point
  package.json
  README.md
"#,
    },
    // --- Charts & Metrics ---
    MermaidTemplate {
        id: "pie",
        name: "Pie Chart",
        category: MermaidTemplateCategory::ChartsMetrics,
        source: r#"pie showData
    title Global Population Distribution
    "Asia" : 59.5
    "Africa" : 18.0
    "Europe" : 9.0
    "North America" : 7.5
    "South America" : 5.5
    "Oceania" : 0.5
"#,
    },
    MermaidTemplate {
        id: "xychart",
        name: "XY Chart",
        category: MermaidTemplateCategory::ChartsMetrics,
        source: r#"xychart-beta
    title "Quarterly Revenue ($K)"
    x-axis [Q1, Q2, Q3, Q4]
    y-axis "Revenue" 0 --> 120
    bar [45, 68, 84, 105]
    line [40, 62, 79, 98]
"#,
    },
    MermaidTemplate {
        id: "quadrant",
        name: "Quadrant Chart",
        category: MermaidTemplateCategory::ChartsMetrics,
        source: r#"quadrantChart
    title Feature Priority Matrix
    x-axis Low Effort --> High Effort
    y-axis Low Impact --> High Impact
    quadrant-1 Plan Carefully
    quadrant-2 Quick Wins
    quadrant-3 Defer
    quadrant-4 Reconsider
    Mermaid Themes: [0.25, 0.85]
    Template Picker: [0.30, 0.78]
    Plugin SDK: [0.82, 0.88]
    Legacy Export: [0.75, 0.25]
"#,
    },
    MermaidTemplate {
        id: "radar",
        name: "Radar Chart",
        category: MermaidTemplateCategory::ChartsMetrics,
        source: r#"radar-beta
    title Renderer Comparison
    axis speed["Speed"], size["Small Size"], offline["Offline"], themes["Themes"], diagrams["Diagrams"]
    curve a["MyMD Native"]{95, 92, 100, 88, 90}
    curve b["Browser Engine"]{45, 20, 60, 95, 95}
    max 100
"#,
    },
    MermaidTemplate {
        id: "sankey",
        name: "Sankey",
        category: MermaidTemplateCategory::ChartsMetrics,
        source: r#"sankey-beta
    Traffic,Docs,45
    Traffic,Playground,35
    Traffic,Download,20
    Docs,Download,25
    Playground,Download,22
    Download,Active Users,52
"#,
    },
    MermaidTemplate {
        id: "treemap",
        name: "Treemap",
        category: MermaidTemplateCategory::ChartsMetrics,
        source: r#"treemap-beta
    "Application Binary"
        "UI & Rendering": 42
        "Text & Fonts": 24
        "Mermaid Engine": 12
        "File & Syntax": 14
        "Locales & Icons": 8
"#,
    },
];

pub fn find_mermaid_template(id: &str) -> Option<&'static MermaidTemplate> {
    MERMAID_TEMPLATES.iter().find(|t| t.id == id)
}

/// Insert or replace a leading `%%{init: ...}%%` directive in Mermaid source.
pub fn upsert_mermaid_init_directive(source: &str, directive: &str) -> String {
    let trimmed_start = source.trim_start_matches([' ', '\t', '\r', '\n']);
    let leading_ws_len = source.len() - trimmed_start.len();
    if trimmed_start.starts_with("%%{") {
        if let Some(close_rel) = trimmed_start.find("}%%") {
            let after_close = leading_ws_len + close_rel + 3;
            let rest = source[after_close..].trim_start_matches(['\r', '\n']);
            if rest.is_empty() {
                return format!("{directive}\n");
            }
            return format!("{directive}\n{rest}");
        }
    }
    if source.trim().is_empty() {
        format!("{directive}\n")
    } else {
        format!("{directive}\n{source}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_mermaid_templates_expose_non_empty_syntax_hints() {
        assert!(!MERMAID_TEMPLATES.is_empty());
        for tmpl in MERMAID_TEMPLATES {
            let hint = tmpl.syntax_hint();
            assert!(!hint.is_empty(), "empty syntax hint for {}", tmpl.id);
            assert!(
                !hint.starts_with("---") && !hint.starts_with("%%"),
                "syntax hint for {} should skip frontmatter/comments, got {hint:?}",
                tmpl.id
            );
        }
        assert_eq!(find_mermaid_template("flowchart").unwrap().syntax_hint(), "flowchart TD");
        assert_eq!(find_mermaid_template("sequence").unwrap().syntax_hint(), "sequenceDiagram");
        assert_eq!(find_mermaid_template("treeview").unwrap().syntax_hint(), "treeView-beta");
    }
}
