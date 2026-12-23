with tokens as (select 'service' as kind, null::text as name) select name from tokens where kind = 'service'
