select sum(qty) as units, max(discount) as discount, count(discount) as discounted from lines having count(discount) > 0
