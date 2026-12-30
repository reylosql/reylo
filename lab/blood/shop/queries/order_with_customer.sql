select o.id, o.total, json_object('id', c.id, 'name', c.name, 'tier', c.tier) as customer
from orders o join customers c on c.id = o.customer_id
where o.id = :id
