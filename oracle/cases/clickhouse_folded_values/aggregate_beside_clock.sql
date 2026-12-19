SELECT count() AS n, if(toHour(now()) < 12, 'am', 'pm') AS period FROM t1_3
