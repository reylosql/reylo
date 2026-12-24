select name from tokens where kind = 'service' group by name having count(*) > 0
