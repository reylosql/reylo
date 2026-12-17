select p.pid from (orders o left join payments p on p.customer_id = o.customer_id and p.id > 100) as p(oid, ocid, pid, pcid, fmt, lbl) where p.oid is not null
