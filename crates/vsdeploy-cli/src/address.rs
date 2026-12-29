//! How a person names an Installation (D61): one address,
//! `REMOTE/STORE/PROJECT/INSTALLATION`, of which a command may be given the
//! end alone, and a Project by its beginning. [`settle`] decides whether a
//! command acts in the Project of its directory, where the context fills the
//! rest (`crate::scope`), or in another one, which a server is asked for
//! (`crate::elsewhere`).
use crate::{
    options::{OnInstallation, OnTarget, Written},
    scope::{
        Chosen, FromVariables, INSTALLATION_VARIABLE, On, Origin, Scope, ScopeError,
        TARGET_VARIABLE, Variables, Wanted,
    },
};
use std::{fmt, str::FromStr};
use vsdeploy_domain::{IdPrefix, ProjectId, ProjectName};
use vsdeploy_protocol::InstallationSelector;
use vsdeploy_workspace::target::Target;

/// What a person writes where a command takes an Installation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Address {
    /// `web`: an Installation of the directory's Project; outside a Project
    /// the Project itself.
    Word(ProjectName),
    /// `app/web`
    Path {
        project: ProjectName,
        installation: InstallationSelector,
    },
    /// `box/main/app/web`
    Full {
        target: Target,
        project: ProjectName,
        installation: InstallationSelector,
    },
}

const FORMS: &str = "expected INSTALLATION, PROJECT/INSTALLATION or \
                     REMOTE/STORE/PROJECT/INSTALLATION; a Project with a / in its name goes by its ID";

impl FromStr for Address {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        let said = |error: &dyn fmt::Display| error.to_string();
        let project = |text: &str| ProjectName::new(text).map_err(|error| said(&error));
        let installation = |text: &str| {
            text.parse::<InstallationSelector>()
                .map_err(|error| said(&error))
        };
        let parts: Vec<&str> = text.split('/').collect();
        match parts[..] {
            [word] => project(word).map(Self::Word),
            [first, last] => Ok(Self::Path {
                project: project(first)?,
                installation: installation(last)?,
            }),
            [remote, store, first, last] => Ok(Self::Full {
                target: format!("{remote}/{store}")
                    .parse()
                    .map_err(|error: vsdeploy_workspace::target::InvalidTarget| said(&error))?,
                project: project(first)?,
                installation: installation(last)?,
            }),
            _ => Err(FORMS.to_owned()),
        }
    }
}
impl fmt::Display for Address {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Word(word) => write!(f, "{word}"),
            Self::Path {
                project,
                installation,
            } => write!(f, "{project}/{installation}"),
            Self::Full {
                target,
                project,
                installation,
            } => write!(f, "{target}/{project}/{installation}"),
        }
    }
}
impl Address {
    pub(crate) fn target(&self) -> Option<&Target> {
        match self {
            Self::Full { target, .. } => Some(target),
            Self::Word(_) | Self::Path { .. } => None,
        }
    }

    /// The Installation, when the address names one of the Project `own`;
    /// `None` for another Project's.
    pub(crate) fn within(&self, own: &Own<'_>) -> Result<Option<InstallationSelector>, String> {
        match self {
            Self::Word(word) => match word.as_str().parse() {
                Ok(selector) => Ok(Some(selector)),
                Err(error) => Err(format!("{error}")),
            },
            Self::Path {
                project,
                installation,
            }
            | Self::Full {
                project,
                installation,
                ..
            } => Ok(own.is(project).then(|| installation.clone())),
        }
    }
}

/// What a person writes where a command takes a Project (`-p`): the address
/// of an Installation without its last part.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ProjectAddress {
    target: Option<Target>,
    project: ProjectName,
}

impl ProjectAddress {
    /// Its last part.
    pub(crate) fn project(&self) -> &ProjectName {
        &self.project
    }
}

const PROJECT_FORMS: &str =
    "expected PROJECT or REMOTE/STORE/PROJECT; a Project with a / in its name goes by its ID";

impl FromStr for ProjectAddress {
    type Err = String;
    fn from_str(text: &str) -> Result<Self, String> {
        let (target, project) = match text.split('/').collect::<Vec<_>>()[..] {
            [project] => (None, project),
            [remote, store, project] => {
                let target = format!("{remote}/{store}").parse::<Target>();
                (Some(target.map_err(|error| error.to_string())?), project)
            }
            _ => return Err(PROJECT_FORMS.to_owned()),
        };
        let project = ProjectName::new(project).map_err(|error| error.to_string())?;
        Ok(Self { target, project })
    }
}
impl ProjectAddress {
    pub(crate) fn target(&self) -> Option<&Target> {
        self.target.as_ref()
    }

    /// Whether it names the Project of the directory.
    pub(crate) fn names(&self, own: &Own<'_>) -> bool {
        own.is(&self.project)
    }
}
impl fmt::Display for ProjectAddress {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.target {
            Some(target) => write!(f, "{target}/{}", self.project),
            None => write!(f, "{}", self.project),
        }
    }
}

/// The Project of the directory a command runs in.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Own<'a> {
    pub(crate) id: ProjectId,
    /// As its manifest says, if that can be read.
    pub(crate) name: Option<&'a str>,
}
impl Own<'_> {
    /// Whether an address names this Project, by name or by the start of
    /// its ID.
    fn is(&self, project: &ProjectName) -> bool {
        let text = project.as_str();
        self.name == Some(text)
            || text
                .parse::<IdPrefix>()
                .is_ok_and(|prefix| prefix.matches(self.id.as_uuid()))
    }
}

/// What a command looks for in another Project.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Part {
    /// The Project itself.
    Project,
    /// The only Installation it has.
    Only,
    Installation(InstallationSelector),
}

/// Something outside the directory's Project, as far as it was named.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Elsewhere {
    pub(crate) target: Option<Chosen<Target>>,
    pub(crate) project: ProjectName,
    pub(crate) part: Part,
    /// Where the Project and the Installation were named.
    pub(crate) origin: Origin,
}
impl Elsewhere {
    fn new(address: &Address, target: Option<Chosen<Target>>, origin: Origin) -> Self {
        let (project, part) = match address {
            Address::Word(project) => (project, Part::Only),
            Address::Path {
                project,
                installation,
            }
            | Address::Full {
                project,
                installation,
                ..
            } => (project, Part::Installation(installation.clone())),
        };
        Self {
            target,
            project: project.clone(),
            part,
            origin,
        }
    }
    /// The Project alone, for a command of the whole of it.
    fn project(self) -> Self {
        Self {
            part: Part::Project,
            ..self
        }
    }
    /// The Project and the Installation as they were named.
    pub(crate) fn named(&self) -> String {
        match &self.part {
            Part::Installation(installation) => format!("{}/{installation}", self.project),
            Part::Project | Part::Only => self.project.to_string(),
        }
    }
}

/// Where a command acts, before anything is looked up.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Settled {
    /// In the directory's Project, or on a Target alone: what is still open
    /// comes from the variables and the context.
    Here { on: On, variables: FromVariables },
    /// In another Project, or outside of one: the context says nothing.
    Elsewhere(Elsewhere),
}

/// Take apart what a command names. A written address is stronger than the
/// variables, and one address speaks for all of its parts (D61).
pub(crate) fn settle(
    scope: &Scope<'_>,
    variables: &Variables,
    own: Option<Own<'_>>,
) -> Result<Settled, ScopeError> {
    let settled = named(scope, variables, own)?;
    match (&settled, scope.object) {
        // What the context holds is of another Project.
        (Settled::Elsewhere(it), Some(_)) => Err(ScopeError::AtElsewhere(it.named())),
        _ => Ok(settled),
    }
}

fn named(
    scope: &Scope<'_>,
    variables: &Variables,
    own: Option<Own<'_>>,
) -> Result<Settled, ScopeError> {
    if let Some(project) = scope.project {
        return in_project(scope, project, variables, own);
    }
    let Scope { on, wanted, .. } = *scope;
    let from_target = variables.target()?;
    let address = variables.address(own.as_ref())?;
    match &on.installation {
        Some(Written::Value(written)) => written_address(on, written, from_target, own),
        Some(Written::At(at)) => Ok(Settled::Here {
            on: On {
                target: on.on.target.clone(),
                installation: Some(Written::At(*at)),
            },
            variables: FromVariables {
                target: from_target,
                installation: None,
            },
        }),
        None => unwritten(on, wanted, (from_target, address), own),
    }
}

/// A command that names its Project by `-p`, with or without an Installation
/// of it.
fn in_project(
    scope: &Scope<'_>,
    address: &ProjectAddress,
    variables: &Variables,
    own: Option<Own<'_>>,
) -> Result<Settled, ScopeError> {
    let on = scope.on;
    let target = one_target(on.on.target.as_ref(), address.target.as_ref(), address)?;
    let here = own.is_some_and(|own| own.is(&address.project));
    let installation = match &on.installation {
        Some(Written::Value(Address::Word(word))) if !here => {
            let installation = word
                .as_str()
                .parse()
                .map_err(|error| ScopeError::Address(format!("{error}")))?;
            Some(Written::Value(Address::Path {
                project: address.project.clone(),
                installation,
            }))
        }
        Some(Written::Value(whole @ (Address::Path { .. } | Address::Full { .. }))) => {
            return Err(ScopeError::TwoProjects(whole.to_string()));
        }
        Some(Written::At(_)) if !here => {
            return Err(ScopeError::AtElsewhere(address.to_string()));
        }
        // One of this directory, or none.
        written => written.clone(),
    };
    let whole = !here && installation.is_none();
    let on = OnInstallation {
        on: OnTarget { target },
        installation,
    };
    if whole {
        let elsewhere = Elsewhere {
            target: elsewhere_target(on.on.target, address)?.or(variables.target()?),
            project: address.project.clone(),
            part: Part::Project,
            origin: Origin::Written,
        };
        return Ok(Settled::Elsewhere(elsewhere));
    }
    let scope = Scope {
        on: &on,
        project: None,
        ..*scope
    };
    named(&scope, variables, own)
}

/// The Target of a command that writes one with `-t`, in an address, or both.
fn one_target(
    option: Option<&Written<Target>>,
    of_address: Option<&Target>,
    address: &impl fmt::Display,
) -> Result<Option<Written<Target>>, ScopeError> {
    match (option, of_address) {
        (Some(Written::Value(option)), Some(target)) if option != target => {
            Err(ScopeError::TwoTargets {
                option: format!("-t {option}"),
                address: address.to_string(),
            })
        }
        (Some(Written::At(_)), Some(target)) => Err(ScopeError::AtBesideAddress(target.clone())),
        (_, Some(target)) => Ok(Some(Written::Value(target.clone()))),
        (option, None) => Ok(option.cloned()),
    }
}

/// The written Target of a command in another Project, where the context has
/// nothing to say.
fn elsewhere_target(
    written: Option<Written<Target>>,
    address: &impl fmt::Display,
) -> Result<Option<Chosen<Target>>, ScopeError> {
    match written {
        Some(Written::Value(target)) => Ok(Some(Chosen::written(target))),
        Some(Written::At(_)) => Err(ScopeError::AtElsewhere(address.to_string())),
        None => Ok(None),
    }
}

fn written_address(
    on: &OnInstallation,
    address: &Address,
    from_target: Option<Chosen<Target>>,
    own: Option<Own<'_>>,
) -> Result<Settled, ScopeError> {
    let target = one_target(on.on.target.as_ref(), address.target(), address)?;
    let here = match &own {
        Some(own) => address.within(own).map_err(ScopeError::Address)?,
        None => None,
    };
    if let Some(selector) = here {
        return Ok(Settled::Here {
            on: On {
                target,
                installation: Some(Written::Value(selector)),
            },
            variables: FromVariables {
                target: from_target,
                installation: None,
            },
        });
    }
    let target = elsewhere_target(target, address)?.or(from_target);
    let elsewhere = Elsewhere::new(address, target, Origin::Written);
    Ok(Settled::Elsewhere(elsewhere))
}

/// A command that writes no Installation: the variable may name one.
fn unwritten(
    on: &OnInstallation,
    wanted: Wanted,
    (from_target, address): (Option<Chosen<Target>>, Option<Address>),
    own: Option<Own<'_>>,
) -> Result<Settled, ScopeError> {
    // A written Target that is not the address's leaves the address out.
    let stands = |address: &Address| match (&on.on.target, address.target()) {
        (Some(Written::Value(written)), Some(target)) => written == target,
        (Some(Written::At(_)), Some(_)) => false,
        (_, None) | (None, Some(_)) => true,
    };
    let address = address.filter(stands);
    let of_address = address.as_ref().and_then(Address::target);
    if let (None, Some(target), Some(variable)) = (&on.on.target, of_address, &from_target)
        && *target != variable.value
    {
        return Err(ScopeError::Variable {
            variable: INSTALLATION_VARIABLE,
            value: address
                .as_ref()
                .map_or_else(String::new, ToString::to_string),
            reason: format!("it names another Store than {TARGET_VARIABLE}"),
        });
    }
    let target = of_address.cloned().map(|value| Chosen {
        value,
        origin: Origin::Variable(INSTALLATION_VARIABLE),
    });
    let mut here = None;
    if let (Some(address), Some(own)) = (&address, &own) {
        here = address.within(own).map_err(ScopeError::Address)?;
    }
    let origin = Origin::Variable(INSTALLATION_VARIABLE);
    // A command of a whole Project stays in the directory's, if there is one.
    let whole = matches!(wanted, Wanted::Project | Wanted::Filter);
    if let Some(address) = &address
        && here.is_none()
        && (wanted == Wanted::Installation || (whole && own.is_none()))
    {
        let written = elsewhere_target(on.on.target.clone(), address)?;
        let target = written.or(target).or(from_target);
        let elsewhere = Elsewhere::new(address, target, origin);
        return Ok(Settled::Elsewhere(if whole {
            elsewhere.project()
        } else {
            elsewhere
        }));
    }
    match wanted {
        Wanted::Installation if own.is_none() => return Err(ScopeError::Nameless),
        Wanted::Project | Wanted::Filter if own.is_none() => return Err(ScopeError::Projectless),
        Wanted::Installation | Wanted::Project | Wanted::Filter | Wanted::Target => {}
    }
    // In a Project, another one's address says nothing about a Target.
    let target = target.filter(|_| own.is_none() || here.is_some());
    Ok(Settled::Here {
        on: On {
            target: on.on.target.clone(),
            installation: None,
        },
        variables: FromVariables {
            target: target.or(from_target),
            installation: here.map(|value| Chosen { value, origin }),
        },
    })
}

impl Variables {
    /// What `VSD_TARGET` names.
    pub(crate) fn target(&self) -> Result<Option<Chosen<Target>>, ScopeError> {
        let Some(value) = &self.target else {
            return Ok(None);
        };
        match value.parse::<Target>() {
            Ok(target) => Ok(Some(Chosen {
                value: target,
                origin: Origin::Variable(TARGET_VARIABLE),
            })),
            Err(error) => Err(ScopeError::Variable {
                variable: TARGET_VARIABLE,
                value: value.clone(),
                reason: error.to_string(),
            }),
        }
    }

    /// The address of `VSD_INSTALLATION`, checked whether or not it is used.
    fn address(&self, own: Option<&Own<'_>>) -> Result<Option<Address>, ScopeError> {
        let Some(value) = &self.installation else {
            return Ok(None);
        };
        let checked = value.parse::<Address>().and_then(|address| {
            if let Some(own) = own {
                address.within(own)?;
            }
            Ok(address)
        });
        checked.map(Some).map_err(|reason| ScopeError::Variable {
            variable: INSTALLATION_VARIABLE,
            value: value.clone(),
            reason,
        })
    }
}

/// An address, or another text, as one word of a shell command.
pub(crate) fn shell(address: impl fmt::Display) -> String {
    let text = address.to_string();
    let plain = |c: char| c.is_alphanumeric() || "/._-+:@,=".contains(c);
    // zsh expands a word that starts with `=`.
    if !text.is_empty() && text.chars().all(plain) && !text.starts_with('=') {
        text
    } else {
        format!("'{}'", text.replace('\'', "'\\''"))
    }
}

#[cfg(test)]
#[path = "address_tests.rs"]
mod tests;
