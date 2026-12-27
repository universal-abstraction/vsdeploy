use super::*;
use crate::options::OnTarget;

const OWN: &str = "3f9c2a1b-0000-4000-8000-000000000001";

fn own() -> Own<'static> {
    Own {
        id: OWN.parse().unwrap(),
        name: Some("app"),
    }
}
fn on(target: Option<&str>, installation: Option<&str>) -> OnInstallation {
    OnInstallation {
        on: OnTarget {
            target: target.map(|text| text.parse().unwrap()),
        },
        installation: installation.map(|text| text.parse().unwrap()),
    }
}
fn settle(
    on: &OnInstallation,
    wanted: Wanted,
    variables: &Variables,
    own: Option<Own<'_>>,
) -> Result<Settled, ScopeError> {
    let scope = Scope {
        wanted,
        ..Scope::installation(on)
    };
    super::settle(&scope, variables, own)
}
fn variables(target: Option<&str>, installation: Option<&str>) -> Variables {
    Variables {
        target: target.map(str::to_owned),
        installation: installation.map(str::to_owned),
    }
}
/// What is not named is "" below.
fn text(value: Option<impl ToString>) -> String {
    value.map_or_else(String::new, |value| value.to_string())
}
fn elsewhere(settled: Settled) -> (String, String, Origin) {
    let Settled::Elsewhere(it) = settled else {
        panic!("{settled:?} is in the directory's Project");
    };
    let target = it.target.as_ref().map(|chosen| &chosen.value);
    (text(target), it.named(), it.origin)
}
/// The Target and the Installation a command names, and what the variables
/// add to them.
fn here(settled: Settled) -> [String; 4] {
    let Settled::Here { on, variables } = settled else {
        panic!("{settled:?} is in another Project");
    };
    [
        text(on.target.map(|it| named(&it))),
        text(on.installation.map(|it| named(&it))),
        text(variables.target.map(|it| it.value)),
        text(variables.installation.map(|it| it.value)),
    ]
}
fn named<T: ToString>(written: &Written<T>) -> String {
    match written {
        Written::Value(value) => value.to_string(),
        Written::At(at) => format!("{at:?}"),
    }
}
const VARIABLE: Origin = Origin::Variable(INSTALLATION_VARIABLE);

#[test]
fn an_address_has_one_two_or_four_parts() {
    for text in [
        "web",
        "app/web",
        "box/main/app/web",
        "box/main/3f9c2a1b/web",
    ] {
        assert_eq!(text.parse::<Address>().unwrap().to_string(), text);
    }
    for text in [
        "",
        "app/",
        "/web",
        "main/app/web",
        "a/b/c/d/e",
        "box//app/web",
    ] {
        assert!(text.parse::<Address>().is_err(), "{text}");
    }
    let error = "main/app/web".parse::<Address>().unwrap_err();
    assert!(
        error.contains("REMOTE/STORE/PROJECT/INSTALLATION"),
        "{error}"
    );
}

#[test]
fn one_word_is_an_installation_in_a_project_and_a_project_outside() {
    let none = Variables::default();
    let command = on(None, Some("web"));
    let inside = settle(&command, Wanted::Installation, &none, Some(own())).unwrap();
    assert_eq!(here(inside), ["", "web", "", ""]);
    let outside = settle(&command, Wanted::Installation, &none, None).unwrap();
    assert_eq!(
        elsewhere(outside),
        (String::new(), "web".to_owned(), Origin::Written)
    );
}

#[test]
fn an_address_of_the_directorys_project_uses_its_context() {
    let none = Variables::default();
    let settled = |text| {
        settle(
            &on(None, Some(text)),
            Wanted::Installation,
            &none,
            Some(own()),
        )
    };
    let whole = ["box/main", "web", "", ""];
    assert_eq!(here(settled("app/web").unwrap()), ["", "web", "", ""]);
    assert_eq!(here(settled("box/main/app/web").unwrap()), whole);
    // The Project may be named by the start of its ID.
    assert_eq!(here(settled("box/main/3f9c2a1b/web").unwrap()), whole);
    assert_eq!(
        elsewhere(settled("shop/web").unwrap()),
        (String::new(), "shop/web".to_owned(), Origin::Written)
    );
}

#[test]
fn the_written_store_and_the_address_agree() {
    let none = Variables::default();
    let settled = |target, installation| {
        let command = on(Some(target), Some(installation));
        settle(&command, Wanted::Installation, &none, Some(own()))
    };
    let whole = "box/main/shop/web";
    let found = (
        "box/main".to_owned(),
        "shop/web".to_owned(),
        Origin::Written,
    );
    assert_eq!(elsewhere(settled("box/main", whole).unwrap()), found);
    assert_eq!(elsewhere(settled("box/main", "shop/web").unwrap()), found);
    let error = settled("lab/main", whole).unwrap_err();
    assert_eq!(
        error.to_string(),
        "-t lab/main and box/main/shop/web name different Stores; leave one of them out"
    );
    // The context of this Project says nothing about another one.
    let error = settled("@", "shop/web").unwrap_err();
    assert_eq!(error.code(), "context");
    let error = settled("@", whole).unwrap_err();
    assert_eq!(error.code(), "invalid_input");
}

#[test]
fn the_variables_are_weaker_than_what_is_written() {
    let set = variables(Some("box/main"), Some("shop/web"));
    let wanted = Wanted::Installation;
    // A written Installation takes the Store of VSD_TARGET, a whole address
    // takes nothing.
    let written = settle(&on(None, Some("blog/web")), wanted, &set, None).unwrap();
    assert_eq!(
        elsewhere(written),
        (
            "box/main".to_owned(),
            "blog/web".to_owned(),
            Origin::Written
        )
    );
    let whole = settle(&on(None, Some("lab/main/blog/web")), wanted, &set, None).unwrap();
    assert_eq!(elsewhere(whole).0, "lab/main");
    // Nothing written: the variable names it, also from inside a Project.
    for own in [None, Some(own())] {
        let named = settle(&on(None, None), wanted, &set, own).unwrap();
        assert_eq!(
            elsewhere(named),
            ("box/main".to_owned(), "shop/web".to_owned(), VARIABLE)
        );
    }
    let short = variables(None, Some("web"));
    let inside = settle(&on(None, None), wanted, &short, Some(own())).unwrap();
    assert_eq!(here(inside), ["", "", "", "web"]);
}

#[test]
fn a_whole_address_in_the_variable_speaks_for_its_store() {
    let wanted = Wanted::Installation;
    let whole = variables(None, Some("box/main/app/web"));
    let inside = settle(&on(None, None), wanted, &whole, Some(own())).unwrap();
    assert_eq!(here(inside), ["", "", "box/main", "web"]);
    // A command of a Target takes the Store, unless it is another Project's.
    let store = settle(&on(None, None), Wanted::Target, &whole, None).unwrap();
    assert_eq!(here(store), ["", "", "box/main", ""]);
    let other = variables(None, Some("box/main/shop/web"));
    let store = settle(&on(None, None), Wanted::Target, &other, Some(own())).unwrap();
    assert_eq!(here(store), ["", "", "", ""]);
    // Another written Store leaves the whole address out.
    let other = settle(&on(Some("lab/main"), None), wanted, &whole, Some(own())).unwrap();
    assert_eq!(here(other), ["lab/main", "", "", ""]);
    let two = variables(Some("lab/main"), Some("box/main/app/web"));
    let error = settle(&on(None, None), wanted, &two, None).unwrap_err();
    assert!(
        error.to_string().starts_with(INSTALLATION_VARIABLE),
        "{error}"
    );
}

#[test]
fn a_variable_that_is_no_address_is_an_error() {
    for (target, installation, name) in [
        (Some("box"), None, TARGET_VARIABLE),
        (None, Some("a/b/c"), INSTALLATION_VARIABLE),
    ] {
        let set = variables(target, installation);
        let error = settle(&on(None, None), Wanted::Installation, &set, None).unwrap_err();
        assert_eq!(error.code(), "invalid_input");
        assert!(error.to_string().starts_with(name), "{error}");
    }
}

#[test]
fn outside_a_project_a_command_of_one_needs_a_name() {
    let none = Variables::default();
    let error = settle(&on(None, None), Wanted::Installation, &none, None).unwrap_err();
    assert_eq!(error, ScopeError::Nameless);
}

#[test]
fn a_printed_address_can_be_pasted_into_a_shell() {
    assert_eq!(shell("box/main/app/web"), "box/main/app/web");
    assert_eq!(shell("box/main/My app/web"), "'box/main/My app/web'");
    assert_eq!(shell("box/main/it's/web"), "'box/main/it'\\''s/web'");
}

#[test]
fn a_project_is_named_by_the_beginning_of_an_address() {
    for text in ["app", "box/main/app", "box/main/3f9c2a1b"] {
        assert_eq!(text.parse::<ProjectAddress>().unwrap().to_string(), text);
    }
    for text in ["", "box/app", "box/main/", "box/main/app/web"] {
        assert!(text.parse::<ProjectAddress>().is_err(), "{text}");
    }
}

/// A command of a whole Project: `-p`, `-i` and the Store it names.
fn whole(
    (project, target, installation): (Option<&str>, Option<&str>, Option<&str>),
    variables: &Variables,
    own: Option<Own<'_>>,
) -> Result<Settled, ScopeError> {
    let project = project.map(|text| text.parse().unwrap());
    let on = on(target, installation);
    super::settle(&Scope::filter(&on, project.as_ref()), variables, own)
}

#[test]
fn a_command_of_a_whole_project_takes_it_from_p() {
    let none = Variables::default();
    let written =
        |target: &str, named: &str| (target.to_owned(), named.to_owned(), Origin::Written);
    for (command, found) in [
        ((Some("shop"), None, None), written("", "shop")),
        (
            (Some("box/main/shop"), None, None),
            written("box/main", "shop"),
        ),
        (
            (Some("shop"), Some("box/main"), None),
            written("box/main", "shop"),
        ),
        ((Some("shop"), None, Some("web")), written("", "shop/web")),
        ((None, None, Some("shop/web")), written("", "shop/web")),
    ] {
        for own in [None, Some(own())] {
            assert_eq!(elsewhere(whole(command, &none, own).unwrap()), found);
        }
    }
    // The directory's own Project keeps its context.
    let own_one = whole((Some("box/main/app"), None, None), &none, Some(own())).unwrap();
    assert_eq!(here(own_one), ["box/main", "", "", ""]);
    let narrowed = whole((Some("app"), None, Some("web")), &none, Some(own())).unwrap();
    assert_eq!(here(narrowed), ["", "web", "", ""]);
}

#[test]
fn outside_a_project_the_variables_address_names_the_project() {
    let set = variables(None, Some("box/main/shop/web"));
    let found = ("box/main".to_owned(), "shop".to_owned(), VARIABLE);
    let settled = whole((None, None, None), &set, None).unwrap();
    assert_eq!(elsewhere(settled), found);
    // In a Project it says nothing about the commands of the whole of it.
    let settled = whole((None, None, None), &set, Some(own())).unwrap();
    assert_eq!(here(settled), ["", "", "", ""]);
    let error = whole((None, None, None), &Variables::default(), None).unwrap_err();
    assert_eq!(error, ScopeError::Projectless);
}

#[test]
fn a_project_is_named_once_and_never_by_the_context_of_another() {
    let none = Variables::default();
    let code = |command| whole(command, &none, Some(own())).unwrap_err().code();
    assert_eq!(
        code((Some("shop"), None, Some("shop/web"))),
        "invalid_input"
    );
    assert_eq!(
        code((Some("box/main/shop"), Some("lab/main"), None)),
        "invalid_input"
    );
    assert_eq!(code((Some("shop"), Some("@"), None)), "context");
    assert_eq!(code((Some("shop"), None, Some("@"))), "context");
}

/// Else `deploy --release @` of another Project would deploy its default.
#[test]
fn an_object_of_the_context_is_never_one_of_another_project() {
    let on = on(None, Some("shop/web"));
    let at = Some(crate::options::At::Smart);
    let scope = Scope::installation(&on).object(at, crate::scope::Field::Release);
    let error = super::settle(&scope, &Variables::default(), Some(own())).unwrap_err();
    assert_eq!(error.code(), "context");
}
