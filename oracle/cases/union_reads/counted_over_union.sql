select o.org, (select count(*) from invoices i where i.org_id = o.org) as n from (select :org_id::int as org union all select parent_id from orgs where id = :org_id) o
