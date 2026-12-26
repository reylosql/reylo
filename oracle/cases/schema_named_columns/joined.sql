select app.orgs.name, app.members.email from app.members join app.orgs on app.orgs.id = app.members.org_id where app.members.org_id = :org and app.members.id = :id
