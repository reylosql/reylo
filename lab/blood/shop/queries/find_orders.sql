select o.ID, o.total, o.paid, c.tier, c.name as "group"
from orders o
join customers c on c.id = o.customer_id
where o.total >= :least -- of the order
