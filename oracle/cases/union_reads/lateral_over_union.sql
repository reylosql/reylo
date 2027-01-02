select o.org, x.id from (select :org_id::int as org union all select parent_id from orgs where id = :org_id) o, lateral (select id from invoices i where i.org_id = o.org order by id limit 2) x
