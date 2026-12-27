# Contribution guide

Thank you for helping with knightsaber. Fixes, features, better documentation and clear bug reports are all welcome.

## Report a bug or suggest a feature

[Open an issue](https://github.com/punk-raven/knightsaber/issues). For a bug, say:

- what you did, what you expected and what happened instead
- which version you use, and whether it is the server or the Action
- what the log says. Remove keys, tokens and private code first

**Found a security problem?** Do not describe it in public. Open an issue that only asks for a private contact.

For a large change, open an issue before you write code, so that nobody works for nothing. Small fixes can go straight to a pull request.

## Set it up

You need Git, Docker and Rust through [rustup](https://rustup.rs), which installs the right version by itself.

1. Fork the repository, then clone your fork:

   ```sh
   git clone https://github.com/<your-account>/knightsaber.git
   cd knightsaber
   ```

2. Start the database for the tests:

   ```sh
   docker compose up -d --wait
   ```

3. Run the tests:

   ```sh
   cargo test --workspace
   ```

The tests need no `.env`, no GitHub App and no key of an AI provider. To run the server itself, follow [Development](docs/development.md#develop).

## Make the change

1. Create a branch from `main`.
2. Find the right place. [The list of crates](docs/development.md#code) says what each one does.
3. Add a test that fails without your change.
4. Update the README or the guide in [`docs`](docs) if people will notice the change.

Some rules keep the project simple and safe:

- **No key in the tests.** Use a local stand-in for GitHub and for the models, like the tests that are there.
- **New features that cost money or send data somewhere are off** until somebody switches them on.
- **Every AI provider is treated the same.** None is the default.
- **Tables change through a new file** in `crates/server/migrations`. Never edit one that was released.
- **No `unsafe` code, and no `unwrap` outside of tests.** The checks below refuse both.
- **New libraries need a reason.** Say in the pull request why the project needs it.
- **No secrets or private code**, also not in tests, pictures or examples.

## Check it

All three have to pass:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

[GitHub runs them](.github/workflows/ci.yml) on every pull request too. Running them first saves you a round. [Development](docs/development.md#check-it) lists more checks, for speed and for proofs.

## Open the pull request

- Keep it to one topic. Two small pull requests are easier to review than a large one.
- Write commit messages that say what the commit does, such as "Show the open settings tab on a phone".
- Describe what changes for people who use knightsaber, and how you tested it.
- Add pictures from before and after if you changed how something looks, in light and dark mode and on a phone.
- Leave the version in `Cargo.toml` alone. It changes with a release.

A maintainer reviews every pull request before it is merged into `main`.

## License

knightsaber is under the [MIT License](LICENSE). By contributing, you agree that your work is published under it too.
