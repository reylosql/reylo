select id, user_id, code, quantity, total, paid, gift, label, ref, placed_on, shipped_at, updated_at, cast(price as real) as price
from orders
where id = :id
