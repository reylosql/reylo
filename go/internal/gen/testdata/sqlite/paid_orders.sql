select id, max(placed_on) as latest
from orders
where paid = :paid and code = :code and placed_on >= cast(:since as text)
group by id
