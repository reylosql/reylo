select 10 + (select count(*) from nothing group by () having false) as n,
       jsonb_build_object('n', (select count(*) from nothing group by () having false),
                          'x', (select 1 from nothing group by () order by generate_series(1, 0))) as j
