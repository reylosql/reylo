select json_array(price > 100, tag in ('bravo', 'echo')) as bucket, count(*) as n from entries group by price > 100, tag in ('bravo', 'echo') with rollup
