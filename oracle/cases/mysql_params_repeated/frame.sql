select sum(level) over (order by level range between :near::float preceding and current row) as nearby from gauges
