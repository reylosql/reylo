with input as (select :id::int as id, :note::text as note) update app.orgs set note = input.note from input where app.orgs.id = input.id returning app.orgs.name, app.orgs.note
