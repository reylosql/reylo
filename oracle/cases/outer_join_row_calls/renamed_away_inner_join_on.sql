select o.id, p.pid from orders o left join payments as p(pid, cid, fmt, lbl) on p.cid = o.customer_id and p.pid > 100 join customers c on p.label <> c.id::text
