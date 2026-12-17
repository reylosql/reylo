select o.id, nn.id as pid from orders o left join payments_of(1) as nn on nn.customer_id = o.customer_id and nn.id > 100 where nn.nn is not null
