select k.id from (values ('9007199254740992'::pg_catalog.int8)) p(customer_id)
join bigkeys k on p.customer_id = k.id
