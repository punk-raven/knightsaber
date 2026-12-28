use super::{Pack, PackRule};

pub(super) static PACK: Pack = Pack {
    key: "github-workflows",
    name: "GitHub workflows",
    files: &[
        ".github/workflows/*.yml",
        ".github/workflows/*.yaml",
        "action.yml",
        "action.yaml",
    ],
    not_reported: "the names of steps and jobs, the order of keys, and expressions whose value nobody \
                   outside can choose, such as a commit hash or a number.",
    rules: &[
        PackRule {
            id: "github-workflows/outside-text-in-run",
            text: "Pass text that others can write, such as a title, comment, branch name or input, to a script through env, never as an expression inside run or script.",
            reason: "GitHub puts the text into the script before it starts, so a title with shell commands in it runs them with the rights of the job.",
            bad: "- run: echo \"${{ github.event.issue.title }}\"",
            good: "- run: echo \"$TITLE\"\n  env:\n    TITLE: ${{ github.event.issue.title }}",
        },
        PackRule {
            id: "github-workflows/fork-code-with-rights",
            text: "Never check out and run code of a pull request in a workflow on pull_request_target or workflow_run, which has secrets and a token that can write.",
            reason: "Anybody can open a pull request from a fork, and its build or test scripts could then read the secrets and change the repository.",
            bad: "on: pull_request_target\n# ...\n- uses: actions/checkout@v4\n  with:\n    ref: ${{ github.event.pull_request.head.sha }}\n- run: npm ci",
            good: "on: pull_request\n# ...\n- uses: actions/checkout@v4\n- run: npm ci",
        },
        PackRule {
            id: "github-workflows/broad-token",
            text: "Give the token only the permissions that the job uses. Do not write write-all, or a write permission that no step needs.",
            reason: "Every action and script in the job can use the token, so one bad dependency could push code or publish a release.",
            bad: "permissions: write-all",
            good: "permissions:\n  contents: read\n  issues: write",
        },
        PackRule {
            id: "github-workflows/moving-action",
            text: "Pin an action from outside GitHub and your own organization to a full commit hash when the job has secrets or can write.",
            reason: "A branch or tag can be moved to other code, which then runs with the secrets of the job without any change here.",
            bad: "- uses: someone/deploy@main\n  with:\n    key: ${{ secrets.DEPLOY_KEY }}",
            good: "- uses: someone/deploy@<full commit hash> # v2.1.0\n  with:\n    key: ${{ secrets.DEPLOY_KEY }}",
        },
        PackRule {
            id: "github-workflows/exposed-secret",
            text: "Keep secrets out of logs, uploaded artifacts and caches, also in another form such as base64 or as a part of a file.",
            reason: "GitHub hides only the exact text in logs and nothing in files, so everybody who can read the run could copy the secret.",
            bad: "- run: env > debug.txt\n  env:\n    KEY: ${{ secrets.DEPLOY_KEY }}\n- uses: actions/upload-artifact@v4\n  with:\n    path: debug.txt",
            good: "- run: ./deploy.sh > debug.txt # never writes KEY\n  env:\n    KEY: ${{ secrets.DEPLOY_KEY }}",
        },
        PackRule {
            id: "github-workflows/unchecked-commenter",
            text: "Check who wrote a comment or issue before it starts a job that has secrets or can write.",
            reason: "On a public repository anybody can comment, so a stranger could start a deployment or spend money.",
            bad: "on: issue_comment\njobs:\n  deploy:\n    if: github.event.comment.body == '/deploy'",
            good: "on: issue_comment\njobs:\n  deploy:\n    if: >-\n      github.event.comment.body == '/deploy' &&\n      contains(fromJSON('[\"OWNER\", \"MEMBER\"]'), github.event.comment.author_association)",
        },
        PackRule {
            id: "github-workflows/hidden-failure",
            text: "Let a step that checks something fail. Do not hide its result with continue-on-error, with || true, or with a pipe in a shell without pipefail.",
            reason: "The job stays green although the check failed, so broken code is merged. Without shell: bash, only the last command of a pipe counts.",
            bad: "- run: npm test | tee test.log",
            good: "- run: npm test | tee test.log\n  shell: bash # sets pipefail",
        },
        PackRule {
            id: "github-workflows/release-after-failure",
            text: "Publish or deploy only when the jobs and steps before it have succeeded. Do not put always() or !cancelled() on it without checking their results.",
            reason: "These conditions also hold after a failure, so a version whose tests failed goes out.",
            bad: "deploy:\n  needs: test\n  if: always() && github.ref == 'refs/heads/main'",
            good: "deploy:\n  needs: test\n  if: github.ref == 'refs/heads/main'",
        },
        PackRule {
            id: "github-workflows/always-true-condition",
            text: "Write the whole condition of an if inside one ${{ }}, or without any.",
            reason: "Text around the braces turns the result into a text that is not empty. That always counts as true, so the step runs every time.",
            bad: "if: ${{ github.ref }} == 'refs/heads/main'",
            good: "if: github.ref == 'refs/heads/main'",
        },
        PackRule {
            id: "github-workflows/outside-text-in-env-file",
            text: "Do not write text that others can choose to GITHUB_ENV or GITHUB_PATH, and give it a random delimiter in GITHUB_OUTPUT.",
            reason: "A line break in the text adds another variable, and some of them make later steps run a command.",
            bad: "- run: echo \"TITLE=$(cat title.txt)\" >> \"$GITHUB_ENV\" # from an artifact of a fork",
            good: "- run: ./label.sh \"$(cat title.txt)\"",
        },
    ],
};
