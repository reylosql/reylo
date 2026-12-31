update orders set total += isnull(case when id > :after then :price end, total) output inserted.total
