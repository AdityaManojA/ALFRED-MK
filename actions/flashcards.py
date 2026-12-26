"""Study cards with spaced repetition, in ~/.alfred/flashcards.json as {deck: [card]}."""
from __future__ import annotations

from datetime import date, timedelta

from core import store

_WAIT = (0, 1, 3, 7, 16, 35, 90)      # days until a card returns, after that many right answers in a row


def flashcards(parameters: dict) -> str:
    p = parameters or {}
    action = str(p.get("action") or "decks").lower()
    deck = str(p.get("deck") or "").strip().lower()
    today = date.today().isoformat()
    data = store.load("flashcards", {})

    if action == "decks":
        return "\n".join(f"{d}: {len(c)} cards, {sum(x['due'] <= today for x in c)} to practise today"
                         for d, c in data.items()) or "No cards yet. Say, for example, 'make ten flashcards about cell biology'."
    if action == "add":
        cards = [{"q": str(c.get("question") or "").strip(), "a": str(c.get("answer") or "").strip(), "box": 0, "due": today}
                 for c in p.get("cards") or [] if isinstance(c, dict)]
        cards = [c for c in cards if c["q"] and c["a"]]
        if not cards:
            return "I need at least one card with a question and an answer."
        deck = deck or "general"

        def edit(d):
            have = d.setdefault(deck, [])
            fresh = [c for c in cards if c["q"].lower() not in {h["q"].lower() for h in have}]
            have.extend(fresh)
            return len(fresh), len(have)

        new, total = store.change("flashcards", {}, edit, f"cards in {deck}")
        return f"Added {new} card{'' if new == 1 else 's'} to '{deck}', now {total}."
    if deck not in data:
        if deck or len(data) != 1:
            return f"Which deck? You have: {', '.join(data) or 'none'}."
        deck, = data
    if action == "remove":
        if not p.get("deck"):
            return "Which deck should I remove?"
        store.change("flashcards", {}, lambda d: d.pop(deck), f"remove deck {deck}")
        return f"Removed the deck '{deck}'."
    said = ""
    if action == "answer":
        right, asked = p.get("correct"), str(p.get("question") or "").strip().lower()
        if not isinstance(right, bool):
            return "Was the answer correct?"

        def mark(d):
            card = next((c for c in d[deck] if c["q"].lower() == asked), None)
            if card:
                card["box"] = min(card["box"] + 1, len(_WAIT) - 1) if right else 0
                # A missed card goes to the back, so it returns today but not straight away.
                card["due"] = (date.today() + timedelta(days=_WAIT[card["box"]])).isoformat()
                d[deck].remove(card)
                d[deck].append(card)
            return card

        if not store.change("flashcards", {}, mark, "flashcard answer"):
            return "That question is not in the deck. Repeat it exactly as it was given."
        said, data = "Noted. ", store.load("flashcards", {})
    elif action != "quiz":
        return "Unknown action. Use add, quiz, answer, decks or remove."
    due = [c for c in data[deck] if c["due"] <= today]
    if not due:
        return f"{said}Nothing left to practise in '{deck}' today. The next card is due {min(c['due'] for c in data[deck])}."
    return (f"{said}{len(due)} to go. Ask this and wait, without giving the answer away. "
            f"Question: {due[0]['q']} | Answer: {due[0]['a']}")


TOOL = {
    "name": "flashcards",
    "description": (
        "Study cards that return after a day, then three, then a week: 'make ten flashcards about the French "
        "Revolution', 'quiz me'. Ask one card at a time, judge the user's reply yourself, then call answer, which "
        "gives the next card."
    ),
    "parameters": {"type": "OBJECT", "properties": {
        "action": {"type": "STRING", "description": "add | quiz | answer | decks | remove"},
        "deck": {"type": "STRING", "description": "The subject, e.g. 'french revolution'. Always give it with add."},
        "cards": {"type": "ARRAY", "description": "add: the cards.", "items": {"type": "OBJECT", "properties": {
            "question": {"type": "STRING"}, "answer": {"type": "STRING"}}, "required": ["question", "answer"]}},
        "question": {"type": "STRING", "description": "answer: the question that was asked, word for word."},
        "correct": {"type": "BOOLEAN", "description": "answer: whether the user got it right."},
    }, "required": ["action"]},
    "handler": flashcards,
}
