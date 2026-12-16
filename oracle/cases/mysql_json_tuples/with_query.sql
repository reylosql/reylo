with t as (select id, price, quantity from entries) select json_array(t.id, t.price, t.quantity) as doc from t
