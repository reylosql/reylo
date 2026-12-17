select nn from (select o.customer_id, nullif(o.id, o.id) as nn from orders o) x left join payments p on p.customer_id = x.customer_id where p.nn is not null
