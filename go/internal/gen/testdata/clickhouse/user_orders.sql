select id, total, placed_at, status, items, lines.sku, lines.price, spot, extra, either
from orders
where user_id = {user_id:UInt64} and placed_at >= {since:DateTime64(6, 'UTC')} and status in {statuses:Array(Enum16('paid' = 1, 'refunded, once' = 300))}
order by id
