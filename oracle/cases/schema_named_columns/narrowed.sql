select note, orgs.note as same, app.orgs.note as whole from app.orgs where app.orgs.note is not null
