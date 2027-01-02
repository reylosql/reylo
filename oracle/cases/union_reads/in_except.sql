select id, org_id from invoices where org_id in (select id from orgs except select :org_id::int)
