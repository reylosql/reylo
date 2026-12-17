select (select json_object('rank', rank() over w, 'rep', any_value(s.region)) from sales s where false window w as (order by count(*))) as doc
