select c.id, l.o from customers c cross join lateral (select json_build_object('ids', json_agg(o.id), 'top', max(o.amount)) as o from orders o where o.customer_id = c.id) l
