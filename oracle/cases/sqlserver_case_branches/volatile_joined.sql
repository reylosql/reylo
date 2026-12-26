select case when d.v is null then 0 else d.v end as again from orders o join (select id, case when checksum(newid()) % 2 = 0 then id end as v from invoices) d on d.id = o.invoice_id
