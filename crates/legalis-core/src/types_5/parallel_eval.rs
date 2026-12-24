//! Parallel evaluation of a [`Condition`] (the `parallel` feature).

use rayon::prelude::*;

use super::{Condition, EvaluationContext, EvaluationError, MAX_CONDITION_DEPTH};

impl Condition {
    /// Evaluates this condition with parallel processing for independent conditions.
    ///
    /// When the `parallel` feature is enabled, this method will evaluate independent
    /// And/Or branches in parallel for better performance on multi-core systems.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use legalis_core::{Condition, ComparisonOp, EvaluationContext, RegionType, RelationshipType, DurationUnit};
    /// use chrono::NaiveDate;
    ///
    /// struct MyContext { age: u32, income: u64 }
    ///
    /// impl EvaluationContext for MyContext {
    ///     fn get_attribute(&self, _key: &str) -> Option<String> { None }
    ///     fn get_age(&self) -> Option<u32> { Some(self.age) }
    ///     fn get_income(&self) -> Option<u64> { Some(self.income) }
    ///     fn get_current_date(&self) -> Option<NaiveDate> { None }
    ///     fn check_geographic(&self, _region_type: RegionType, _region_id: &str) -> bool { false }
    ///     fn check_relationship(&self, _relationship_type: RelationshipType, _target_id: Option<&str>) -> bool { false }
    ///     fn get_residency_months(&self) -> Option<u32> { None }
    ///     fn get_duration(&self, _unit: DurationUnit) -> Option<u32> { None }
    ///     fn get_percentage(&self, _context: &str) -> Option<u32> { None }
    ///     fn evaluate_formula(&self, _formula: &str) -> Option<f64> { None }
    /// }
    ///
    /// let ctx = MyContext { age: 25, income: 45000 };
    ///
    /// // Complex condition with multiple independent checks
    /// let condition = Condition::age(ComparisonOp::GreaterOrEqual, 18)
    ///     .and(Condition::income(ComparisonOp::LessThan, 50000));
    ///
    /// // Evaluates branches in parallel when possible
    /// let result = condition.evaluate_parallel(&ctx);
    /// ```
    pub fn evaluate_parallel<C: EvaluationContext + Sync>(
        &self,
        context: &C,
    ) -> Result<bool, EvaluationError> {
        self.evaluate_parallel_with_depth(context, 0, MAX_CONDITION_DEPTH)
    }
    #[allow(clippy::too_many_lines)]
    fn evaluate_parallel_with_depth<C: EvaluationContext + Sync>(
        &self,
        context: &C,
        depth: usize,
        max_depth: usize,
    ) -> Result<bool, EvaluationError> {
        if depth > max_depth {
            return Err(EvaluationError::MaxDepthExceeded { max_depth });
        }
        match self {
            Self::Age { .. }
            | Self::Income { .. }
            | Self::HasAttribute { .. }
            | Self::AttributeEquals { .. }
            | Self::DateRange { .. }
            | Self::Geographic { .. }
            | Self::EntityRelationship { .. }
            | Self::ResidencyDuration { .. }
            | Self::Duration { .. }
            | Self::Percentage { .. }
            | Self::SetMembership { .. }
            | Self::Pattern { .. }
            | Self::Calculation { .. }
            | Self::Threshold { .. }
            | Self::Fuzzy { .. }
            | Self::Temporal { .. }
            | Self::Custom { .. } => self.evaluate(context),
            Self::Composite {
                conditions,
                threshold,
            } => {
                crate::simple_eval::validate_composite(conditions, *threshold)
                    .map_err(|message| EvaluationError::Custom { message })?;
                let results: Vec<_> = conditions
                    .par_iter()
                    .map(|(weight, cond)| {
                        cond.evaluate_parallel_with_depth(context, depth + 1, max_depth)
                            .map(|satisfied| if satisfied { *weight } else { 0.0 })
                    })
                    .collect();
                for result in &results {
                    if let Err(e) = result {
                        return Err(e.clone());
                    }
                }
                // Summed in order, as the sequential evaluator does.
                let mut total_score = 0.0;
                for weight in results.iter().filter_map(|r| r.as_ref().ok()) {
                    total_score += weight;
                }
                Ok(crate::simple_eval::composite_holds(total_score, *threshold))
            }
            Self::Probabilistic {
                condition,
                probability,
                threshold,
            } => {
                crate::simple_eval::validate_probabilistic(*probability, *threshold)
                    .map_err(|message| EvaluationError::Custom { message })?;
                let satisfied =
                    condition.evaluate_parallel_with_depth(context, depth + 1, max_depth)?;
                Ok(crate::simple_eval::probabilistic_holds(
                    satisfied,
                    *probability,
                    *threshold,
                ))
            }
            Self::And(left, right) => {
                let (left_result, right_result) = rayon::join(
                    || left.evaluate_parallel_with_depth(context, depth + 1, max_depth),
                    || right.evaluate_parallel_with_depth(context, depth + 1, max_depth),
                );
                match (left_result, right_result) {
                    (Ok(true), Ok(true)) => Ok(true),
                    (Ok(false), _) | (_, Ok(false)) => Ok(false),
                    (Err(e), _) | (_, Err(e)) => Err(e),
                }
            }
            Self::Or(left, right) => {
                let (left_result, right_result) = rayon::join(
                    || left.evaluate_parallel_with_depth(context, depth + 1, max_depth),
                    || right.evaluate_parallel_with_depth(context, depth + 1, max_depth),
                );
                match (left_result, right_result) {
                    (Ok(true), _) | (_, Ok(true)) => Ok(true),
                    (Ok(false), Ok(false)) => Ok(false),
                    (Err(e), _) | (_, Err(e)) => Err(e),
                }
            }
            Self::Not(inner) => {
                let result = inner.evaluate_parallel_with_depth(context, depth + 1, max_depth)?;
                Ok(!result)
            }
        }
    }
    /// Evaluates a collection of conditions in parallel.
    ///
    /// This is useful when you have multiple independent conditions to evaluate
    /// and want to leverage parallel processing.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use legalis_core::{Condition, ComparisonOp, EvaluationContext, RegionType, RelationshipType, DurationUnit};
    /// use chrono::NaiveDate;
    ///
    /// struct MyContext { age: u32, income: u64 }
    ///
    /// impl EvaluationContext for MyContext {
    ///     fn get_attribute(&self, _key: &str) -> Option<String> { None }
    ///     fn get_age(&self) -> Option<u32> { Some(self.age) }
    ///     fn get_income(&self) -> Option<u64> { Some(self.income) }
    ///     fn get_current_date(&self) -> Option<NaiveDate> { None }
    ///     fn check_geographic(&self, _region_type: RegionType, _region_id: &str) -> bool { false }
    ///     fn check_relationship(&self, _relationship_type: RelationshipType, _target_id: Option<&str>) -> bool { false }
    ///     fn get_residency_months(&self) -> Option<u32> { None }
    ///     fn get_duration(&self, _unit: DurationUnit) -> Option<u32> { None }
    ///     fn get_percentage(&self, _context: &str) -> Option<u32> { None }
    ///     fn evaluate_formula(&self, _formula: &str) -> Option<f64> { None }
    /// }
    ///
    /// let ctx = MyContext { age: 25, income: 45000 };
    /// let conditions = vec![
    ///     Condition::age(ComparisonOp::GreaterOrEqual, 18),
    ///     Condition::income(ComparisonOp::LessThan, 50000),
    /// ];
    ///
    /// let results = Condition::evaluate_all_parallel(&conditions, &ctx);
    /// assert_eq!(results.len(), 2);
    /// ```
    pub fn evaluate_all_parallel<C: EvaluationContext + Sync>(
        conditions: &[Condition],
        context: &C,
    ) -> Vec<Result<bool, EvaluationError>> {
        conditions
            .par_iter()
            .map(|cond| cond.evaluate_parallel(context))
            .collect()
    }
}
