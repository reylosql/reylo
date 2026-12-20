select min(qty) as least from lines having count(*) >= 0
