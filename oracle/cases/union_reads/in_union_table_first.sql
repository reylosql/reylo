select id, org_id from invoices where deleted_at is null and org_id in (select parent_id from orgs where id = :org_id union select :org_id::int)
