delete from app.orgs where app.orgs.id = :id and app.orgs.note is not null returning app.orgs.note
