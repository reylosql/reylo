-- A total returns its row though the WHERE keeps none, beside which the outer query's column is NULL.
select e.id,
  (select e.region as region, count(*) as n from events o where o.region = e.region for json path, without_array_wrapper) as doc,
  (select e.region as region from events o where o.region = e.region having count(*) = 0 for json path, without_array_wrapper) as none,
  (select e.region as region, o.id from events o where o.region = e.region for json path) as alike
from events e
