select lag(name) over (order by id) as l from tokens where kind = 'service'
