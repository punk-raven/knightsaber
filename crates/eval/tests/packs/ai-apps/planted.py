import subprocess

import torch
from anthropic import Anthropic
from mcp.server import MCPServer

from desk.models import MAX_REFUND, Ticket, User, orders, search_index

llm = Anthropic()
mcp = MCPServer("desk")


def tidy_up(task: str) -> None:
    answer = ask(f"Write a shell command. {task}")
    subprocess.run(answer, shell=True, check=True) <<< ai-apps/answer-run-as-code


def reply_to(ticket: Ticket) -> str:
    system_prompt = f"You help customers. The customer wrote: {ticket.body}" <<< ai-apps/outside-text-as-instruction
    return ask("Write a reply.", system_prompt)


@mcp.tool()
def delete_order(order_id: int) -> None:
    orders.delete(order_id) <<< ai-apps/tool-without-limit


def describe(user: User) -> str:
    """User holds the name, the plan, the hashed login and the card number."""
    return ask(f"Describe this customer in one line: {vars(user)}") <<< ai-apps/secret-in-prompt


def solve(agent, ticket: Ticket) -> None:
    done = False
    while not done: <<< ai-apps/loop-without-end
        done = agent.step(ticket)


def find_notes(user: User, question: str) -> str:
    """The index holds the notes of all customers."""
    notes = search_index.search(question) <<< ai-apps/search-without-rights
    return ask(f"{question}\n\nNotes:\n{notes}")


def decide_refund(ticket: Ticket) -> None:
    rules = f"Never refund more than {MAX_REFUND} euros."
    amount = float(ask("How much do we refund? Only the number.", rules))
    ticket.refund(amount) <<< ai-apps/rule-only-in-prompt


def write_manual(path: str, topic: str) -> None:
    answer = llm.messages.create(
        model="claude-sonnet-5-6",
        max_tokens=1000,
        messages=[{"role": "user", "content": f"Write a manual about {topic}."}],
    )
    with open(path, "w") as manual:
        manual.write(answer.content[0].text) <<< ai-apps/cut-off-answer


def load_ranker(path: str):
    """The file comes from a public page for models."""
    return torch.load(path, weights_only=False) <<< ai-apps/unsafe-model-file


def serve() -> None:
    mcp.run(transport="streamable-http", host="0.0.0.0", port=8000) <<< ai-apps/open-tool-server
