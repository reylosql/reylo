update users u
set (name, bio) = (
  select p.name, p.bio
  from jsonb_populate_record(u, :patch::jsonb('{
    "type": "object",
    "properties": {
      "name": { "type": "string" },
      "bio": { "type": ["string", "null"] }
    },
    "additionalProperties": false
  }')) p
)
where u.id = :id
returning u.name, u.bio
