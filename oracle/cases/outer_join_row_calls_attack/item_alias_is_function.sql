select o.id, nn.id as pid from orders o left join lateral payments_of(o.customer_id) as nn on true where nn.nn is not null
