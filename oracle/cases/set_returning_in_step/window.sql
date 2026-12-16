select generate_series(1, 2) as g, count(*) over (partition by generate_series(1, 3)) as n
