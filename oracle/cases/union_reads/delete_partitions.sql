delete from events where org_id in (select :org_id::int union select parent_id from orgs where id = :org_id)
