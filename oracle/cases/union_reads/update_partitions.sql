update events e set id = e.id + 100 from (select :org_id::int as org union all select parent_id from orgs where id = :org_id) o where e.org_id = o.org
