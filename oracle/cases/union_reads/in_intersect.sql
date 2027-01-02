select id, org_id from invoices where org_id in (select :org_id::int intersect select id from orgs)
