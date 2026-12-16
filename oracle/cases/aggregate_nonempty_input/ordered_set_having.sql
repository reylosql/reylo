select percentile_disc(0.5) within group (order by id) as p, mode() within group (order by tier) as m from customers having count(*) > 0
