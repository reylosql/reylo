update payments p set customer_id = 1 where p.label is not null returning p.label as value
