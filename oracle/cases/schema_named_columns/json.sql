select json_build_object('name', app.orgs.name, 'note', app.orgs.note) as doc from app.orgs where app.orgs.note is not null and app.orgs.id = :id
