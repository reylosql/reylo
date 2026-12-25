select app.orgs.name, old.orgs.note from app.orgs join old.orgs on old.orgs.id = app.orgs.id where app.orgs.id = :id
