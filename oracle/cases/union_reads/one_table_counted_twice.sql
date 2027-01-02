select count(*) as n from (select 1 as org from orgs union all select parent_id from orgs) o where (select count(*) from invoices i where i.org_id = o.org) > 0
