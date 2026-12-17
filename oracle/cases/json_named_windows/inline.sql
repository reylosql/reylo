select jsonb_build_object('rank', row_number() over (order by s.id), 'price', s.price, 'qty', s.qty) as doc from sales s
