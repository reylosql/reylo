with a as (select status as kind from notes), notes as (select 'x' as kind) select kind from a
