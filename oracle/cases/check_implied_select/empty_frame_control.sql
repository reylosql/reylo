select first_value(name) over (order by id rows between 1 following and 1 following) as f from tokens where name is not null
