select a, coalesce(d, 0) as n from g join generate_series(1, 2) as d (day) on d.day = g.a group by cube (g.a, coalesce(day, 0))
