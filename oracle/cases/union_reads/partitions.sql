select i.id from events e join invoices i on i.org_id = e.org_id where e.id = :id
