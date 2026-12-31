# Contributing to GitHub Actions Maintainer

This repository holds the `github-actions-maintainer` CLI, the container action built from it, and the reusable workflows that ThreatFlux repositories call. A change to an action input, an output or a reusable workflow reaches every repository that uses it, so keep existing callers working.

## Getting Started

1. Fork the repository
2. Clone your fork of this repository
3. Create a branch: `git checkout -b feat/your-change`
4. Make your changes
5. Run checks: `make ci`
6. Open a Pull Request

## Development Setup

```bash
make dev-setup
make install-hooks
make ci
```

## Commit Guidelines

We use [Conventional Commits](https://www.conventionalcommits.org/):

- `feat`: new feature
- `fix`: bug fix
- `docs`: documentation only
- `refactor`: code refactoring
- `test`: adding or updating tests
- `chore`: maintenance

## Pull Request Process

- Use a conventional-commit title
- Explain what changed and why
- Add tests or validation where applicable
- When you add or change a CLI option, an action input or a reusable workflow input, update its description in the YAML and its row in the README tables

### PR Checklist

- [ ] Code follows project style (`make fmt`)
- [ ] All tests pass (`make test` and `make script-tests`)
- [ ] Linting passes (`make lint`)
- [ ] Documentation updated if needed
- [ ] Commit messages follow conventions

## Documentation

- [docs/README.md](docs/README.md) lists every document
- Do not commit plans, dated reviews or evidence dumps; see the [README standards](https://github.com/ThreatFlux/rust-cicd-template/blob/main/docs/README_STANDARDS.md)

## Security Issues

Do not open public issues for security vulnerabilities. See [SECURITY.md](SECURITY.md).
