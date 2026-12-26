SELECT (SELECT max(age) FROM users) AS oldest, now() > toDateTime(0) AS later
