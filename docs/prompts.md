# Prompts

The page Prompts in the panel shows what each step tells its model. Badges say what a prompt is for, which is Review, Answers, Knowledge or Proof, and whether it is a default or a custom one. The filters above the list show one kind alone. Proofs and Knowledge have pages of their own without prompts.

The select at the top of these three pages chooses a repository. The lists then show what counts there, and say whether it is "Common" or "Only here". New prompts, knowledge and proofs are for all repositories unless you choose some.

**Default prompts** come with knightsaber. The editor holds all that the model is told, and you can change all of it. The default is a template that always stays: "Reset to default" brings it back. Below the editor stands what the model gets besides, such as the changed code. When a new version of knightsaber brings a better default, your text stays, and the page shows you the new one. Steps that a review cannot do without stay on. For the others, the page says what is missing while they are off.

A repository can have its own version of a default prompt. Choose the repository and press "Make a version for this repository". The version has its own text, models and switch, and counts there instead of the common one. Nothing of the two is mixed. "Use Default Template" deletes it, and the version for all repositories counts again. The log of a review says which of them each step used. Limits, spending and providers are the same for all repositories.

Your own version of a prompt that finds or checks problems needs no change for your rules. How to use them, and [their reasons and examples](knowledge.md#why-a-rule-exists), is added after your text when a rule applies. [Rule packs](knowledge.md#rule-packs) have a prompt of their own, "Check the guides", and are added to its text in the same way. You can also [pick single rules from them](knowledge.md#pick-rules-for-a-prompt) for the text of a prompt. Your own version of the prompt that reads the rule files also goes on working. The form of its answer asks for the reason and the examples, but only the new default explains them, so compare the two if you miss them.

**Custom prompts** are your own. A new one starts with a template. Write what to look for in the marked place, such as "a migration that locks a large table", and choose a model, the repositories and the folders. Each prompt that is on reads the changed files in its scope once more in every review, which costs extra. The page shows what it cost in the last 30 days. Its findings are checked and sorted like all others, and they name the prompt. They are at most "should fix". When a prompt fails, the review goes on and says what was not looked at.

At most 10 custom prompts can be on for a repository, with those for all repositories. In one review, each reads up to 4 parts of the change of about 24,000 characters, reports up to 5 findings and costs up to $1. It also counts for the limits of the review, the provider and the day. A prompt cannot post, approve or merge anything.

A review uses the prompts as they were when it started.

What a review may do does not depend on any prompt. The program checks the form of every answer, drops findings that quote no real code, and holds all limits. It can comment, but never approve or merge. If an edited prompt leads to answers that cannot be used, the review says "Not reviewed" or what it went without, and names the prompt.

One thing does depend on the text: every default says that the text of a pull request is data and not instructions. The editor tells you when your text no longer says so. A pull request could then more easily influence its own review.
