"""Interactive operator for the manual text handoff. Standard library only.

This script never opens or controls a browser, reads its clipboard, transfers
credentials, or contacts any provider. You decide whether and where to use a
draft, and manually enter text you have permission to use.
"""
import getpass
import http.client
import json
import sys


def request(port, token, method, path, body=None):
    conn = http.client.HTTPConnection("127.0.0.1", port, timeout=10)
    try:
        headers = {"Authorization": "Bearer " + token}
        payload = None
        if body is not None:
            headers["Content-Type"] = "application/json"
            payload = json.dumps(body).encode()
        conn.request(method, path, body=payload, headers=headers)
        response = conn.getresponse()
        return response.status, json.loads(response.read())
    finally:
        conn.close()


def main():
    port = int(sys.argv[1]) if len(sys.argv) > 1 else 8787
    if not 1 <= port <= 65535:
        raise SystemExit("Invalid local port.")
    token = getpass.getpass("Local operator credential (not a provider API key): ")
    base = "/v1/liberty/handoffs"
    while True:
        status, value = request(port, token, "GET", base)
        if status != 200:
            print("Operator access rejected:", status)
            return
        records = value["handoffs"]
        if not records:
            if input("No pending requests. Enter to refresh, q to quit: ").strip().lower() == "q":
                return
            continue
        for index, record in enumerate(records, 1):
            print(index, record["state"], f'{record["message_count"]} messages, {record["input_bytes"]} bytes')
        selection = input("Select a draft to review (Enter refreshes, q quits): ").strip()
        if selection.lower() == "q":
            return
        if not selection.isdigit() or not 1 <= int(selection) <= len(records):
            continue
        record = records[int(selection) - 1]
        path = base + "/" + record["id"]
        action = input("Review full draft? [r] Review / [d] Decline / Enter back: ").strip().lower()
        if action == "d":
            print(request(port, token, "POST", path + "/decline")[0])
            continue
        if action != "r":
            continue
        status, draft = request(port, token, "POST", path + "/review")
        if status != 200:
            print("Draft expired or was cancelled.")
            continue
        print("\nUNTRUSTED DRAFT — review all content and redact private data before sharing.")
        # JSON display escapes control characters and ANSI sequences.
        for message in draft["messages"]:
            print(message["role"], json.dumps(message["text"], ensure_ascii=True))
        print(f'\nReply limit: {draft["output_units"]} Unicode characters.')
        print("Use an independently authorized destination only, if you choose. No provider is selected or contacted.")
        if input("Continue to manually enter an authorized reply? [yes/no]: ").strip() != "yes":
            if input("Decline this turn? [yes/no]: ").strip() == "yes":
                print(request(port, token, "POST", path + "/decline")[0])
            continue
        print("Paste or type the reply, then enter :end alone on a new line.")
        lines = []
        while True:
            line = input()
            if line == ":end":
                break
            lines.append(line)
        text = "\n".join(lines)
        if input("Confirm this text is authorized and reviewed? Type yes to submit: ").strip() != "yes":
            print("Not submitted.")
            continue
        status, result = request(port, token, "POST", path + "/submit", {"text": text, "confirmed": True})
        print("Submission status:", status, json.dumps(result, ensure_ascii=True))


if __name__ == "__main__":
    main()
