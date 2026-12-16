select generate_series(1, 2) as g, count(*) over w as n window w as (partition by generate_series(1, 3))
