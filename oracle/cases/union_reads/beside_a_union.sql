select i.id from invoices i join (select :kind::int as kind union all select kind from events) k on k.kind = i.kind where i.org_id = :org_id and i.deleted_at is null
