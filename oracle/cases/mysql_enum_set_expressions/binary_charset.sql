select lag(e) over (order by id) as prev_e, lag(s) over (order by id) as prev_s, case when id = 2 then e end as maybe_e from raw
