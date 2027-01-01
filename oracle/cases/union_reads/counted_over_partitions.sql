select e.id, (select count(*) from invoices i where i.org_id = e.org_id) as n from events e where e.org_id = :org_id
