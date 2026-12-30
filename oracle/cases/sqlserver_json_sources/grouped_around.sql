-- A grouped subquery that reads the row around it: its keys and its own totals are as their columns are.
select e.id,
  (select o.customer_id, count(*) as n, sum(o.total) as total, max(total) as most, e.region as region, e.id as event from orders o where o.id >= e.id group by o.customer_id for json path) as by_customer
from events e
