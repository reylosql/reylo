select id, org_id from invoices where org_id = :org_id and deleted_at is null
