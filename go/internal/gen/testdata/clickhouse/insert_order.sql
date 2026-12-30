insert into orders (id, user_id, total, placed_at, status, items)
values ({id:UInt64}, {user_id:UInt64}, {total:Decimal(20, 4)}, {placed_at:DateTime64(6, 'UTC')}, {status:Enum16('paid' = 1, 'refunded, once' = 300)}, {items:Array(Tuple(sku String, quantity UInt32, note Nullable(String)))})
