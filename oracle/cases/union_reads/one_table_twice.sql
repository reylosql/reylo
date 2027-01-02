select i.id from (select id as org from orgs where id = :org_id union all select parent_id from orgs where id = :org_id) o join invoices i on i.org_id = o.org
