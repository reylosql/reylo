select o.id, j.key from orders o left join jsonb_each('{"a": 1}'::jsonb) as j on j.key = o.customer_id::text where j.pg_typeof is not null
