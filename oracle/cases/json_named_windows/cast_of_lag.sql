select jsonb_build_object('prev', coalesce(lag(s.qty) over w, 0)::int) as doc, coalesce(lag(s.id) over w, 0)::int as prev from sales s window w as (order by s.id)
