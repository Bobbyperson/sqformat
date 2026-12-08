//! Nesting depth of parsed statements.
//!
//! The formatter and the lint and semantic passes walk the tree recursively. A generated file with, say, a
//! five-thousand-term string concatenation produces a tree deep enough to exhaust a worker
//! thread's stack, which aborts the whole process. Measuring depth here uses an explicit stack, so
//! such a statement can be skipped (or, by the formatter, refused) before any recursive pass sees
//! it.

use sqparse::ast::{
    ClassDefinition, Expression, ForDefinition, FunctionDefinition, FunctionParams,
    GlobalDefinition, IfStatementType, Slot, StatementType, SwitchCaseCondition, TableExpression,
    TableSlotType, VarDefinitionStatement,
};

/// The deepest tree the recursive passes analyze. Ordinary scripts stay far below this; deeper
/// top-level statements are skipped rather than risking a stack overflow on small thread stacks.
pub const MAX_ANALYSIS_DEPTH: usize = 400;

enum Node<'a, 's> {
    Statement(&'a StatementType<'s>),
    Expression(&'a Expression<'s>),
    Function(&'a FunctionDefinition<'s>),
    Class(&'a ClassDefinition<'s>),
    Slot(&'a Slot<'s>),
    Table(&'a TableExpression<'s>),
    Variables(&'a VarDefinitionStatement<'s>),
}

/// Whether the statement nests more than `limit` levels deep.
pub fn exceeds_depth(statement: &StatementType<'_>, limit: usize) -> bool {
    let mut stack = vec![(Node::Statement(statement), 0usize)];
    while let Some((node, depth)) = stack.pop() {
        if depth > limit {
            return true;
        }
        let next = depth + 1;
        let mut push = |node| stack.push((node, next));
        match node {
            Node::Statement(statement) => push_statement(statement, &mut push),
            Node::Expression(expression) => push_expression(expression, &mut push),
            Node::Function(definition) => {
                if let Some(environment) = &definition.environment {
                    push(Node::Expression(&environment.value));
                }
                push_params(&definition.params, &mut push);
                push(Node::Statement(&definition.body));
            }
            Node::Class(definition) => {
                if let Some(extends) = &definition.extends {
                    push(Node::Expression(&extends.name));
                }
                for member in &definition.members {
                    if let Some(attributes) = &member.attributes {
                        push(Node::Table(attributes));
                    }
                    push(Node::Slot(&member.slot));
                }
            }
            Node::Slot(slot) => match slot {
                Slot::Property { initializer, .. } => push(Node::Expression(&initializer.value)),
                Slot::ComputedProperty {
                    name, initializer, ..
                } => {
                    push(Node::Expression(name));
                    push(Node::Expression(&initializer.value));
                }
                Slot::Constructor { definition, .. } | Slot::Function { definition, .. } => {
                    push(Node::Function(definition))
                }
            },
            Node::Table(table) => {
                for slot in &table.slots {
                    match &slot.ty {
                        TableSlotType::Slot(slot) => push(Node::Slot(slot)),
                        TableSlotType::JsonProperty { value, .. } => push(Node::Expression(value)),
                    }
                }
            }
            Node::Variables(definition) => {
                for (variable, _) in &definition.definitions.items {
                    if let Some(initializer) = &variable.initializer {
                        push(Node::Expression(&initializer.value));
                    }
                }
                if let Some(initializer) = &definition.definitions.last_item.initializer {
                    push(Node::Expression(&initializer.value));
                }
            }
        }
    }
    false
}

fn push_params<'a, 's>(params: &'a FunctionParams<'s>, push: &mut impl FnMut(Node<'a, 's>)) {
    let params: Vec<_> = match params {
        FunctionParams::NonVariable {
            params: Some(params),
        } => params
            .items
            .iter()
            .map(|(param, _)| param)
            .chain(std::iter::once(&*params.last_item))
            .collect(),
        FunctionParams::NonEmptyVariable { params, .. } => params
            .items
            .iter()
            .map(|(param, _)| param)
            .chain(std::iter::once(&*params.last_item))
            .collect(),
        FunctionParams::NonVariable { params: None } | FunctionParams::EmptyVariable { .. } => {
            return;
        }
    };
    for param in params {
        if let Some(initializer) = &param.initializer {
            push(Node::Expression(&initializer.value));
        }
    }
}

fn push_statement<'a, 's>(statement: &'a StatementType<'s>, push: &mut impl FnMut(Node<'a, 's>)) {
    match statement {
        StatementType::Block(block) => {
            for statement in &block.statements {
                push(Node::Statement(&statement.ty));
            }
        }
        StatementType::If(statement) => {
            push(Node::Expression(&statement.condition));
            match &statement.ty {
                IfStatementType::NoElse { body } => push(Node::Statement(body)),
                IfStatementType::Else {
                    body, else_body, ..
                } => {
                    push(Node::Statement(&body.ty));
                    push(Node::Statement(else_body));
                }
            }
        }
        StatementType::While(statement) => {
            push(Node::Expression(&statement.condition));
            push(Node::Statement(&statement.body));
        }
        StatementType::DoWhile(statement) => {
            push(Node::Statement(&statement.body.ty));
            push(Node::Expression(&statement.condition));
        }
        StatementType::Switch(statement) => {
            push(Node::Expression(&statement.condition));
            for case in &statement.cases {
                if let SwitchCaseCondition::Case { value, .. } = &case.condition {
                    push(Node::Expression(value));
                }
                for statement in &case.body {
                    push(Node::Statement(&statement.ty));
                }
            }
        }
        StatementType::For(statement) => {
            match &statement.initializer {
                Some(ForDefinition::Definition(definition)) => push(Node::Variables(definition)),
                Some(ForDefinition::Expression(expression)) => push(Node::Expression(expression)),
                None => {}
            }
            if let Some(condition) = &statement.condition {
                push(Node::Expression(condition));
            }
            if let Some(increment) = &statement.increment {
                push(Node::Expression(increment));
            }
            push(Node::Statement(&statement.body));
        }
        StatementType::Foreach(statement) => {
            push(Node::Expression(&statement.array));
            push(Node::Statement(&statement.body));
        }
        StatementType::Return(statement) => {
            if let Some(value) = &statement.value {
                push(Node::Expression(value));
            }
        }
        StatementType::Yield(statement) => {
            if let Some(value) = &statement.value {
                push(Node::Expression(value));
            }
        }
        StatementType::VarDefinition(definition) => push(Node::Variables(definition)),
        StatementType::ConstructorDefinition(statement) => {
            push(Node::Function(&statement.definition))
        }
        StatementType::FunctionDefinition(statement) => push(Node::Function(&statement.definition)),
        StatementType::ClassDefinition(statement) => {
            push(Node::Expression(&statement.name));
            push(Node::Class(&statement.definition));
        }
        StatementType::TryCatch(statement) => {
            push(Node::Statement(&statement.body.ty));
            push(Node::Statement(&statement.catch_body));
        }
        StatementType::Throw(statement) => push(Node::Expression(&statement.value)),
        StatementType::Const(statement) => push(Node::Expression(&statement.initializer.value)),
        StatementType::EnumDefinition(statement) => {
            for entry in &statement.entries {
                if let Some(initializer) = &entry.initializer {
                    push(Node::Expression(&initializer.value));
                }
            }
        }
        StatementType::Expression(statement) => push(Node::Expression(&statement.value)),
        StatementType::Thread(statement) => push(Node::Expression(&statement.value)),
        StatementType::DelayThread(statement) => {
            push(Node::Expression(&statement.duration));
            push(Node::Expression(&statement.value));
        }
        StatementType::WaitThread(statement) => push(Node::Expression(&statement.value)),
        StatementType::WaitThreadSolo(statement) => push(Node::Expression(&statement.value)),
        StatementType::Wait(statement) => push(Node::Expression(&statement.value)),
        StatementType::StructDefinition(statement) => {
            for property in &statement.definition.properties {
                if let Some(initializer) = &property.initializer {
                    push(Node::Expression(&initializer.value));
                }
            }
        }
        StatementType::Global(statement) => match &statement.definition {
            GlobalDefinition::UntypedVar { initializer, .. } => {
                push(Node::Expression(&initializer.value))
            }
            GlobalDefinition::TypedVar(definition) => push(Node::Variables(definition)),
            GlobalDefinition::Const(statement) => {
                push(Node::Expression(&statement.initializer.value))
            }
            GlobalDefinition::Enum(statement) => {
                for entry in &statement.entries {
                    if let Some(initializer) = &entry.initializer {
                        push(Node::Expression(&initializer.value));
                    }
                }
            }
            GlobalDefinition::Class(statement) => {
                push(Node::Expression(&statement.name));
                push(Node::Class(&statement.definition));
            }
            GlobalDefinition::Struct(statement) => {
                for property in &statement.definition.properties {
                    if let Some(initializer) = &property.initializer {
                        push(Node::Expression(&initializer.value));
                    }
                }
            }
            GlobalDefinition::Function { .. } | GlobalDefinition::Type(_) => {}
        },
        StatementType::Empty(_)
        | StatementType::Break(_)
        | StatementType::Continue(_)
        | StatementType::TypeDefinition(_)
        | StatementType::GlobalizeAllFunctions(_)
        | StatementType::Untyped(_) => {}
    }
}

fn push_expression<'a, 's>(expression: &'a Expression<'s>, push: &mut impl FnMut(Node<'a, 's>)) {
    match expression {
        Expression::Parens(expression) => push(Node::Expression(&expression.value)),
        Expression::Index(expression) => {
            push(Node::Expression(&expression.base));
            push(Node::Expression(&expression.index));
        }
        Expression::Property(expression) => push(Node::Expression(&expression.base)),
        Expression::Ternary(expression) => {
            push(Node::Expression(&expression.condition));
            push(Node::Expression(&expression.true_value));
            push(Node::Expression(&expression.false_value));
        }
        Expression::Binary(expression) => {
            push(Node::Expression(&expression.left));
            push(Node::Expression(&expression.right));
        }
        Expression::Prefix(expression) => push(Node::Expression(&expression.value)),
        Expression::Postfix(expression) => push(Node::Expression(&expression.value)),
        Expression::Comma(expression) => {
            for (value, _) in &expression.values.items {
                push(Node::Expression(value));
            }
            push(Node::Expression(&expression.values.last_item));
        }
        Expression::Table(table) => push(Node::Table(table)),
        Expression::Class(expression) => push(Node::Class(&expression.definition)),
        Expression::Array(expression) => {
            for value in &expression.values {
                push(Node::Expression(&value.value));
            }
        }
        Expression::Function(expression) => push(Node::Function(&expression.definition)),
        Expression::Lambda(expression) => {
            push_params(&expression.params, push);
            push(Node::Expression(&expression.value));
        }
        Expression::Call(call) => {
            push(Node::Expression(&call.function));
            for argument in &call.arguments {
                push(Node::Expression(&argument.value));
            }
            if let Some(initializer) = &call.post_initializer {
                push(Node::Table(initializer));
            }
        }
        Expression::Delegate(expression) => {
            push(Node::Expression(&expression.parent));
            push(Node::Expression(&expression.value));
        }
        Expression::Vector(expression) => {
            push(Node::Expression(&expression.x));
            push(Node::Expression(&expression.y));
            push(Node::Expression(&expression.z));
        }
        Expression::Expect(expression) => push(Node::Expression(&expression.value)),
        Expression::Literal(_) | Expression::Var(_) | Expression::RootVar(_) => {}
    }
}
