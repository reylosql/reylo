select at::time as of_timestamp, cast(tz as time) as of_timestamptz, tz::timetz as zoned, label::time as of_text, '12:00'::time as literal, now()::time as clock, ats::time[] as each from moments
