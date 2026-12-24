select name, count(*) as n from tokens where kind = 'service' group by rollup (name)
