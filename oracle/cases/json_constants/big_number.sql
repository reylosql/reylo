-- A whole number past 2^53 - 1 is refused by a client that reads JSON's numbers as doubles, so it is no constant.
select jsonb_build_object('held', 9007199254740991, 'past', 9007199254740993) as doc
