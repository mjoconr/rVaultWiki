# Secrets

Keep passwords and API keys in the secrets drawer, not in page text.

1. Press the **🔑** button in the toolbar.

![The toolbar with the secrets button marked and shown zoomed](images/secrets-1-mac.png)

2. Press **＋ Add Secret** and fill in the details.

![The Secrets drawer with two demo secrets](images/secrets-2-mac.png)

## Done

The secret is listed in the drawer, hidden until you press **Show**.

![The Secrets drawer](images/secrets-2-mac.png)

<details>
<summary>More detail</summary>

Each secret has a type (API key, token, password, private key, connection string or generic). The page keeps only a reference such as `[[secret:<id>|Label]]`, which shows as the label. **Paste Secret** inserts one.

Each secret has **Show**, **Copy**, **Edit**, **Insert link** and **Delete**. A copied secret is cleared from the clipboard after 30 seconds.

**Secret detection:** if a password or key is left in page text, a banner offers to move it into the drawer. Any secret still in page text shows as `••••••`.

</details>
