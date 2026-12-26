select app.orgs.id, (select max(app.members.id) from app.members where app.members.org_id = app.orgs.id) as last from app.orgs where app.orgs.id = :id
