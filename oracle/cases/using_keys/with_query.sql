with wanted as (select :org::int as org_id, :id::int as id) select t.name from wanted join teams t using (org_id, id)
