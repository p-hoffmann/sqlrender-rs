SELECT ROW_NUMBER() OVER (ORDER BY ar1.stratum_1) AS conceptId, ar1.stratum_1 AS conceptName, ar1.count_value AS countValue FROM h.RESULTSDEID.achilles_results AS ar1 WHERE ar1.analysis_id = 113
