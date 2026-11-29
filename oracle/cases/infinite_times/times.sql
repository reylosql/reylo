select at::time as of_timestamp, cast(tz as time) as of_timestamptz, label::time as of_text, '12:00'::time as literal, ats::time[] as each from moments
