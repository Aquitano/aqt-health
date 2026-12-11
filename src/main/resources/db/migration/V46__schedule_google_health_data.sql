-- Preserve custom subsets. The scheduler checks each account's grants before fetching a type.
UPDATE provider_scheduled_sync_configs config
SET data_types = config.data_types || missing.data_types
FROM (SELECT schedule.id, string_agg(',' || new_type, '' ORDER BY position) AS data_types
      FROM provider_scheduled_sync_configs schedule
               CROSS JOIN unnest(ARRAY [
                   'exercise', 'height', 'blood-glucose', 'core-body-temperature', 'oxygen-saturation',
                   'vo2-max', 'run-vo2-max', 'daily-vo2-max', 'daily-heart-rate-zones',
                   'active-energy-burned', 'basal-energy-burned', 'active-minutes', 'active-zone-minutes', 'activity-level', 'altitude',
                   'distance', 'floors', 'sedentary-period', 'swim-lengths-data', 'time-in-heart-rate-zone',
                   'nutrition-log', 'hydration-log', 'electrocardiogram', 'irregular-rhythm-notification',
                   'heart-rate-notification', 'skin-temperature-sensors', 'mindfulness-session',
                   'speed', 'step-cadence', 'stride-length', 'running-vertical-oscillation',
                   'exercise-tcx', 'profile', 'settings', 'paired-devices', 'irn-profile'
                   ]) WITH ORDINALITY AS new_types(new_type, position)
      WHERE schedule.provider_code IN ('google-health', 'google_health')
        AND string_to_array(replace(schedule.data_types, ' ', ''), ',') @> ARRAY [
            'steps', 'sleep', 'heart-rate', 'weight', 'body-fat', 'heart-rate-variability', 'respiratory-rate-sleep-summary',
            'daily-resting-heart-rate', 'daily-heart-rate-variability', 'daily-oxygen-saturation', 'daily-respiratory-rate',
            'daily-sleep-temperature-derivations', 'activity']
        AND NOT string_to_array(replace(schedule.data_types, ' ', ''), ',') @> ARRAY [new_type]
      GROUP BY schedule.id) missing
WHERE config.id = missing.id;
