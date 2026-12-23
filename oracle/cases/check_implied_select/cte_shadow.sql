with tokens as (select * from tokens where kind = 'user') select name from tokens where kind = 'service'
