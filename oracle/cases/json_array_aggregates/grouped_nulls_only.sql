select i.bucket, json_arrayagg(i.qty) as quantities, json_arrayagg(i.qty null on null) as with_nulls from items i where i.bucket = 'quiet' group by i.bucket
