select k.id from (values ('9007199254740992'::amounts.int8)) p(customer_id)
join bigkeys k on p.customer_id = k.id
