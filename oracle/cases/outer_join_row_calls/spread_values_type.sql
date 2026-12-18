select b.id from bigkeys b join (values ((row(0, '9007199254740992'::float8)).*, 1)) p(tag, customer_id, n)
on p.customer_id = b.id
