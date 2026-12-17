select sum(cast(qty as bigint)) as units, max(price) as top_price from lines having 0 < count_big(*) and sum(qty) > 1
