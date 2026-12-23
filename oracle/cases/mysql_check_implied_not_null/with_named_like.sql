with tokens as (select 'service' as kind, cast(null as char(20)) as name) select name from tokens where kind = 'service'
