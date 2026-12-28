# sqlx migrations

This page is for projects that apply their migrations with [sqlx](https://docs.rs/sqlx). A migration can change on its branch, but [never after its merge](../rust/implementation.md#never-change-a-merged-migration) into the default branch. Two of the shared [`just` recipes](../just/README.md) check that, and format the new migrations.

## Set them up

1. In the project's `justfile`, import `rust.just` as described in [Shared `just` recipes](../just/README.md), and give the folders of the migrations, separated by spaces:

   ```just
   migrations := "migrations crates/app/migrations"

   # The default is "sqlite". `uvx sqlfluff dialects` lists the others.
   sql_dialect := "postgres"
   ```

2. Install Deno 2.9 or later as described in [Use them](../just/README.md#use-them), and uv as described in [Python code](../just/README.md#python-code). The recipes only need uv if there is a new migration. They then install the version of sqlfluff pinned in [uv.lock](uv.lock) in the folder `.sql-tools`, which git ignores.
3. In CI, fetch the whole history, for example with `fetch-depth: 0` for `actions/checkout`. In a shallow clone, or without a default branch of `origin`, git cannot tell which migrations are new. The recipes then print one line, and do nothing.
4. If the project defines its own `fmt-check`, add `check-migrations` to the dependencies of that recipe. If it defines its own `fmt-rust`, add `fmt-migrations`.

In a Nix shell, uv is not needed if you add this line to the `mkShell` of the project's `flake.nix`:

```nix
SQL_TOOLS = "${import ./docs/standards/databases/tools.nix { inherit pkgs; }}/bin";
```

With nix-direnv, also add `watch_file docs/standards/databases/tools.nix docs/standards/databases/uv.lock` to the `.envrc`, for the reason given in [Python code](../just/README.md#python-code).

## What the recipes do

| Recipe | What it does | Runs in |
| --- | --- | --- |
| `check-migrations` | Checks the format of the new migrations. Fails if a migration of the default branch was changed, renamed or deleted. | `fmt-check`, so also `check` and `check-merge` |
| `fmt-migrations` | Formats the new migrations with [sqlfluff](https://sqlfluff.com) | `fmt-rust`, so also `fmt` |

A migration is a file directly in one of the folders, with a name such as `0001_users.sql`. It is new if `origin`'s default branch does not have it. The recipes compare the files, including uncommitted ones, with that branch as of the last fetch. A migration that was added there after your branch started does not count as deleted.

The recipes never write to a migration that the default branch has. A project can move the whole folder if the files stay the same and `migrations` gives the new folder.

The [settings](sqlfluff.cfg) only cover the layout. They align the types and the constraints of the columns, and leave long lines as they are.

## If something goes wrong

- **`just fmt` changed a migration that you already applied to your local database:** recreate that database.
- **sqlfluff cannot read a statement:** it does not format the file, and both `just check` and `just fmt` fail. `just fmt` then does not format the Rust code either. First check that `sql_dialect` names the project's database. If the statement is valid, add the line `-- noqa: disable=all` at the top of the migration to leave it out. If the migration starts with `-- no-transaction`, add the line below that one, because sqlx only reads `-- no-transaction` at the start of the file.
