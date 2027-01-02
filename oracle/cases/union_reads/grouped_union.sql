select i.id, i.org_id from (select org, count(*) as n from (select :org_id::int as org union all select parent_id from orgs where id = :org_id) u group by org) o join invoices i on i.org_id = o.org
