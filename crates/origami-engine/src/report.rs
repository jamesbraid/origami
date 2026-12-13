use crate::Result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Severity {
    Error,
    Warning,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Problem {
    pub severity: Severity,
    pub message: String,
    /// What the library says kind of problem it is, when it set one.
    pub kind: Option<origami_machine::error::Kind>,
}

/// What validating a machine found.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub problems: Vec<Problem>,
}

impl Report {
    pub fn error(message: impl Into<String>) -> Self {
        let mut report = Self::default();
        report.push(Severity::Error, message);
        report
    }

    /// An error from the machine library, keeping the kind it set.
    pub fn error_of(error: &(dyn std::error::Error + 'static)) -> Self {
        let mut report = Self::error(error.to_string());
        report.problems[0].kind = origami_machine::error::Kinded::kind_of(error);
        report
    }

    pub fn push(&mut self, severity: Severity, message: impl Into<String>) {
        self.problems.push(Problem {
            severity,
            message: message.into(),
            kind: None,
        });
    }

    pub fn errors(&self) -> impl Iterator<Item = &Problem> {
        self.problems
            .iter()
            .filter(|problem| problem.severity == Severity::Error)
    }

    pub fn warnings(&self) -> impl Iterator<Item = &Problem> {
        self.problems
            .iter()
            .filter(|problem| problem.severity == Severity::Warning)
    }

    pub fn is_ok(&self) -> bool {
        self.errors().next().is_none()
    }

    /// Ok when there is no error, else the first error's message.
    pub fn into_result(self) -> Result<()> {
        match self.errors().next() {
            Some(problem) => Err(problem.message.clone().into()),
            None => Ok(()),
        }
    }
}
