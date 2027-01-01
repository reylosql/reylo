with gone as (delete from invoices i using (select :org_id::int as org union all select parent_id from orgs where id = :org_id) o where i.org_id = o.org returning i.id) select count(*) as n from gone
