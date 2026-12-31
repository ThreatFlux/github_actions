"""Replace only reviewed value spans inside exact maintained-field contexts."""

import re

from api import PolicyError, safe_path

VALUE = "@@RUST_VALUE@@"
EARLY_SHELL = "@@OPTIONAL_EARLY_SHELL@@"
# A neighbouring action's full commit pin and its comment. Dependency updates
# move these every week, so they are matched by shape and never rewritten.
ACTION_PIN = "@@ACTION_PIN@@"
ACTION_PIN_SHAPE = r"[0-9a-f]{40}(?![0-9a-zA-Z])(?: {1,2}#[^\n]*)?"
# Whole comment lines between a mapping key and its selector. They carry notes
# that change with the workflow, so they are skipped and never rewritten.
COMMENT_LINES = "@@OPTIONAL_COMMENT_LINES@@"
COMMENT_LINES_SHAPE = r"(?: *#[^\n]*\n)*"
# A matrix selector's branch for a dated nightly. The date moves and the branch
# goes away once plain nightly builds again; anything else stops the plan.
NIGHTLY_BRANCH = "@@OPTIONAL_NIGHTLY_BRANCH@@"
NIGHTLY_BRANCH_SHAPE = (
    r"(?:matrix\.rust == 'nightly' && 'nightly-[0-9]{4}-[0-9]{2}-[0-9]{2}' \|\| )?"
)
REVIEWED_SHELLS = (
    'SHELL ["/bin/ash", "-eo", "pipefail", "-c"]\n\n',
    'SHELL ["/bin/bash", "-eo", "pipefail", "-c"]\n\n',
)


def version_tuple(version):
    if not re.fullmatch(r"\d+\.\d+\.\d+", version):
        raise PolicyError("Only explicit stable Rust versions are managed")
    return tuple(map(int, version.split(".")))


def render(version, style):
    version_tuple(version)
    if style == "plain":
        return version
    if style == "escaped":
        return version.replace(".", "\\.")
    if style == "bracketed":
        return version.replace(".", "[.]")
    raise PolicyError("Unknown compiler value format")


def states(policy):
    values = [*policy["accepted_states"], policy["target"]]
    versions = [state["stable"]["version"] for state in values]
    target = version_tuple(policy["target"]["stable"]["version"])
    if any(version_tuple(version) > target for version in versions):
        raise PolicyError("Policy would accept a newer compiler and downgrade it")
    return values


def possibilities(policy, kind):
    if kind.startswith("image:"):
        variant = kind.split(":", 1)[1]
        return {state["images"][variant]["reference"] for state in states(policy)}
    return {render(state["stable"]["version"], kind) for state in states(policy)}


def desired(policy, kind):
    if kind.startswith("image:"):
        return policy["target"]["images"][kind.split(":", 1)[1]]["reference"]
    return render(policy["target"]["stable"]["version"], kind)


def expression(template, policy, kind):
    if template.count(VALUE) != 1:
        raise PolicyError("Adapter must bind exactly one value span")
    tokens = {
        VALUE: "(?P<value>" + alternatives(possibilities(policy, kind)) + ")",
        EARLY_SHELL: "(?:" + alternatives(REVIEWED_SHELLS) + ")?",
        ACTION_PIN: ACTION_PIN_SHAPE,
        COMMENT_LINES: COMMENT_LINES_SHAPE,
        NIGHTLY_BRANCH: NIGHTLY_BRANCH_SHAPE,
    }
    for style in ["plain", "escaped", "bracketed"]:
        tokens[f"@@RUST_{style}@@"] = alternatives(possibilities(policy, style))
    for variant in policy["target"]["images"]:
        tokens[f"@@IMAGE_{variant}@@"] = alternatives(
            possibilities(policy, "image:" + variant)
        )
    parts = re.split("(" + "|".join(map(re.escape, tokens)) + ")", template)
    pattern = "".join(tokens.get(part, re.escape(part)) for part in parts)
    # Start on a whole line. Otherwise a commented-out selector still matches after
    # its "#", and the plan would edit the comment and miss the selector's absence.
    return re.compile(pattern if template.startswith("\n") else "(?m:^)" + pattern)


def alternatives(values):
    return "(?:" + "|".join(re.escape(value) for value in sorted(values)) + ")"


def scoped(text, job):
    if job is None:
        return 0, len(text)
    jobs = list(re.finditer(r"(?m)^  ([A-Za-z0-9_-]+):[^\n]*$", text))
    selected = [match for match in jobs if match.group(1) == job]
    if len(selected) != 1:
        raise PolicyError("Reviewed workflow job context changed")
    begin = selected[0].start()
    end = next((match.start() for match in jobs if match.start() > begin), len(text))
    return begin, end


def patch_file(text, adapters, policy):
    replacements = {}
    for adapter in adapters:
        begin, end = scoped(text, adapter.get("job"))
        pattern = expression(adapter["template"], policy, adapter["kind"])
        matches = list(pattern.finditer(text, begin, end))
        if len(matches) != adapter["count"]:
            raise PolicyError(
                "Maintained Rust selector is missing, ambiguous, or changed"
            )
        for match in matches:
            span = match.span("value")
            replacement = desired(policy, adapter["kind"])
            if span in replacements and replacements[span] != replacement:
                raise PolicyError("Conflicting maintained Rust selector adapters")
            replacements[span] = replacement
    spans = sorted(replacements)
    if any(left[1] > right[0] for left, right in zip(spans, spans[1:])):
        raise PolicyError("Overlapping maintained Rust selector adapters")
    for begin, end in reversed(spans):
        text = text[:begin] + replacements[(begin, end)] + text[end:]
    return text


def validate_file(path):
    safe_path(path)
    forbidden = {
        "vendor",
        "fixtures",
        "fuzz",
        "compat",
        "historical",
        "legacy",
        "snapshots",
        "tests",
    }
    if forbidden.intersection(path.lower().split("/")) or path.endswith("Cargo.lock"):
        raise PolicyError(
            "Compatibility, vendor, fixture and lock inputs are not managed"
        )
    if path.endswith("Cargo.toml"):
        raise PolicyError("Cargo package rust-version is not a rollout selector")
