SELECT if(toDateTime(max(c0)) > now() - INTERVAL 5 MINUTE, 'up', 'down') AS c FROM t1_3
