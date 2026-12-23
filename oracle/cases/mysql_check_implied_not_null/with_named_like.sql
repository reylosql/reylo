with tokens as (select 'service' as kind, null as name) select name from tokens where kind = 'service'
